//! The Practice Range's spawn room and its fall out of the map
//! (`crate::map_areas`): invulnerable and healed inside by the mode body
//! graph `0C8E` on the room's `0723`, hero change only inside and where the
//! hero stands, the client's spawn room flag, and the environment's kill;
//! Watchpoint: Gibraltar's kill volumes; and the server placeables of the
//! Range, Rialto and Volskaya.

use super::*;
use crate::combat::{
    Combat, CombatPlayer, ENVIRONMENT_DAMAGE, ENVIRONMENTAL_DEATHS, ENVIRONMENTAL_KILLS,
    FINAL_BLOWS, PlayerEvent, Shooter, ShotContext, apply_player_hits,
};
use crate::map_areas::room_message;
use crate::messages::{HeldReach, Players, deliver_held};
use crate::mode_script::ModeRunner;
use crate::scene::{MOVING_KINDS, filter_component};
use crate::scene_assets::{FellOut, install_collision_build};
use lucy_content::{maps::SpawnChoice, stats::PlayerStats};
use lucy_script::vm::{GameMessage, MessageEnd};
use lucy_wire::combat_messages::CombatNotice;

const OWNER: u32 = 0xa000_0100;
/// The Range's spawn room, the placeable `0D62` runs on.
const ROOM: u32 = 0x8000_007e;
/// The room's game message to the heroes inside (`0723.025`).
const IN_ROOM: u64 = 0x0240_0000_0000_0723;

fn scene() -> PreparedScene {
    let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    assets.set_player_unknowns(lucy_script::vm::Unknowns::Tolerate);
    assets.prepare(GameMap::practice_range()).unwrap()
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

/// A started world whose player has a Soldier: 76 at his spawn point, with
/// what the Range's `13C0` holds to every entity given to his controller
/// and body once, as the room does (`crate::messages::deliver_held`): among
/// them `06FD` (3 respawn seconds), without which `0C8E` counts no respawn.
fn spawned(scene: &PreparedScene, viewer: &PlayerAppearance<'_>) -> WorldDelivery {
    let mut world = WorldDelivery::new(OWNER);
    world.start(scene, viewer, FIRST_TICK).unwrap();
    world.created.insert(OWNER);
    world
        .present(
            scene,
            crate::mode_view::ModeFrame::Full(scene.mode_ui()),
            FIRST_TICK,
        )
        .unwrap();
    let hero = scene.heroes().get(SOLDIER).unwrap();
    world
        .switch(
            scene,
            viewer,
            FIRST_TICK,
            RETAIL_QUANTA,
            OWNER | 1,
            (hero, SkinTheme::default()),
            true,
        )
        .unwrap();
    let mode = ModeRunner::start(scene, FIRST_TICK, Vec::new());
    assert!(mode.graph_driven(), "{:?}", mode.gaps());
    let held = mode.held().to_vec();
    let mut worlds = [&mut world];
    let mut players = Players::new(&mut worlds, FIRST_TICK);
    deliver_held(&held, &mut HeldReach::default(), &mut [&mut players]);
    world
}

/// Puts the body's feet at `position`, facing `yaw`.
fn place(world: &mut WorldDelivery, scene: &PreparedScene, position: [f64; 3], yaw: i32) {
    let body = scene.heroes().get(world.hero().unwrap()).unwrap().body;
    world.mover = Some(scene.player_mover_at(body, 0, position, yaw).unwrap());
}

/// Out on the range, where the first bot stands.
fn outside(scene: &PreparedScene) -> [f64; 3] {
    scene.bots()[0].position
}

fn pick(
    world: &mut WorldDelivery,
    scene: &PreparedScene,
    viewer: &PlayerAppearance<'_>,
    hero: u64,
) {
    let message = Message {
        id: CLIENT_GAME_MESSAGE,
        fields: Fields::from([
            (
                0x78,
                Value::Struct(Fields::from([(0, Value::Unsigned(u64::from(OWNER)))])),
            ),
            (0x80, Value::Blob(hero.to_le_bytes().to_vec())),
            (0xa8, Value::Unsigned(PICK_HERO)),
            (0xb0, Value::Signed(3)),
        ]),
    };
    world
        .game_message(
            scene,
            viewer,
            FIRST_TICK + 10,
            Duration::ZERO,
            RETAIL_QUANTA,
            &message,
        )
        .unwrap();
}

/// The current body's ultimate charge #342e.
fn charge(world: &WorldDelivery) -> f64 {
    let snapshot = world.body_script.as_ref().unwrap().runtime.snapshot();
    snapshot
        .unwrap()
        .variables
        .get(&lucy_script::ultimate::ULT_CHARGE)
        .map_or(0.0, lucy_script::expr::to_float)
}

/// A direct grant (`00EB.025`, `002A` the amount), which the body's `0B8B`
/// rid20 adds to its charge.
fn grant(world: &mut WorldDelivery, amount: f64) {
    let script = world.body_script.as_mut().unwrap();
    script
        .runtime
        .receive_message(
            0,
            0x0240_0000_0000_00eb,
            Variables::from([(0x2a, ScriptValue::Float(amount))]),
        )
        .unwrap();
    assert_eq!(charge(world), amount);
}

fn hit(body: u32, amount: f64) -> PlayerHit {
    PlayerHit {
        body,
        shooter: Shooter {
            source: 0xa000_0201,
            owner: Some(0xa000_0200),
            team: 1,
            bot: false,
        },
        amount,
        critical: false,
        loadout: None,
        frame: FIRST_TICK,
        world_tick: None,
        heal: false,
        pools: lucy_script::vitals::PoolKinds::ALL,
        tags: lucy_script::weapons::DamageTags::NONE,
        direction: None,
        environment: false,
        from: None,
        source: None,
        health_pack: false,
        kill: false,
    }
}

/// The spawn room flag records queued so far: component 74 with field 6
/// alone.
fn flags(world: &WorldDelivery) -> Vec<bool> {
    world
        .queued
        .iter()
        .filter(|record| matches!(record.delivery, Delivery::SpawnFlag { .. }))
        .map(|record| {
            let Some(Operation::Update(components)) = &record.update.operation else {
                panic!("an update");
            };
            assert_eq!(record.update.entity, OWNER);
            let [component] = &components[..] else {
                panic!("one component");
            };
            assert_eq!(component.index, 74);
            assert!(component.fields[..6].iter().all(Option::is_none));
            component.fields[6] == Some(lucy_wire::entity::ComponentValue::U8(1))
        })
        .collect()
}

/// The body's filter word records queued so far: whether each carries the
/// status bit (`crate::scene::SHIELDED`).
fn shields(world: &WorldDelivery) -> Vec<bool> {
    let body = world.current_body().unwrap();
    world
        .queued
        .iter()
        .filter(|record| matches!(record.delivery, Delivery::Filter { .. }))
        .map(|record| {
            let Some(Operation::Update(components)) = &record.update.operation else {
                panic!("an update");
            };
            assert_eq!(record.update.entity, body);
            assert_eq!(components.len(), 1);
            let Some(lucy_wire::entity::ComponentValue::Id(bits)) = &components[0].fields[0] else {
                panic!("component 26's word");
            };
            assert_eq!(components[0].index, 26);
            bits & crate::scene::SHIELDED != 0
        })
        .collect()
}

/// The room's `0723` with its three flags reaches the body, as the room's
/// `0D62` sends it to a hero of its team whose feet are inside
/// (`crate::placed_script`).
fn enter(world: &mut WorldDelivery) {
    let body = world.current_body().unwrap();
    assert!(world.receive_body_message(&GameMessage {
        sender: ROOM,
        target: body,
        message: IN_ROOM,
        parameters: room_message(None),
    }));
}

/// The room lets its `0723` go for the body that walked out.
fn leave(world: &mut WorldDelivery) {
    let body = world.current_body().unwrap();
    assert!(world.end_body_message(&MessageEnd {
        sender: ROOM,
        target: body,
        message: IN_ROOM,
    }));
}

/// Idle commands for `ticks` ticks; the health changes the body's graphs
/// made meanwhile go through the match's combat as in `game_service`.
fn idle(
    world: &mut WorldDelivery,
    scene: &mut PreparedScene,
    viewer: &PlayerAppearance<'_>,
    tick: &mut u32,
    ticks: u32,
) {
    let mut combat = Combat::new(scene);
    for _ in 0..ticks {
        *tick += 1;
        world.queue_commands(
            *tick,
            &[Command {
                frame: *tick,
                ..Command::default()
            }],
        );
        world.release_input(1);
        while world.has_input_work() {
            world
                .advance_input(scene, viewer, RETAIL_QUANTA, 64, None)
                .unwrap();
        }
        let target = world.combat_target(scene, 0).unwrap();
        combat.record_poses(scene, &[target], *tick);
        let context = ShotContext {
            quanta: RETAIL_QUANTA,
            tick: *tick,
            now: Duration::ZERO,
        };
        for shot in world.take_shots() {
            if let PosedShot::Health(change) = shot {
                assert_eq!(change.instigator, ROOM);
                combat.modify_health(scene, &change, context, |_| true);
            }
        }
        let mut stats = PlayerStats::default();
        apply_player_hits(
            scene,
            combat.take_player_hits(),
            &mut [CombatPlayer {
                entity: OWNER,
                world: Some(world),
                stats: &mut stats,
            }],
            *tick,
            Duration::ZERO,
        );
    }
}

/// Idle commands a tick at a time, as `game_service` does: each tick the
/// body's messages are taken (its `0C8E`'s `0685` among them) and then its
/// respawn checked. The last body frame run when it respawned (within
/// `limit` ticks).
fn respawn_frame(
    world: &mut WorldDelivery,
    scene: &PreparedScene,
    viewer: &PlayerAppearance<'_>,
    tick: &mut u32,
    limit: u32,
) -> Option<u32> {
    for _ in 0..limit {
        *tick += 1;
        world.queue_commands(
            *tick,
            &[Command {
                frame: *tick,
                ..Command::default()
            }],
        );
        world.release_input(1);
        while world.has_input_work() {
            world
                .advance_input(scene, viewer, RETAIL_QUANTA, 64, None)
                .unwrap();
        }
        world.take_body_messages();
        // The room routes voice requests every tick too. Do not leave a
        // death cry pending until the revived body's next life.
        world.take_voice_lines(*tick);
        let frame = world.input.processed;
        // A late clock: only the body's `0685` may make it due.
        if world
            .respawn_due(scene, viewer, *tick, Duration::ZERO, RETAIL_QUANTA)
            .unwrap()
        {
            return frame;
        }
    }
    None
}

/// At the spawn point the body is in its room and free to change heroes;
/// with the room's `0723` it is invulnerable (`0C8E` st11) and its filter
/// word carries the status bit, so its client predicts no push. Out on the
/// range, with the message let go, the bit goes, it takes damage, the
/// client's flag goes off (once), and a pick is refused. Back in the room
/// the flag comes back on and `0C8E` st13 heals it 400 a second, the room
/// its instigator.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn the_spawn_room_shields_heals_and_gates_hero_change() {
    let mut scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    let body = world.current_body().unwrap();
    world.area_step(&scene, &viewer);
    assert_eq!(world.in_spawn_room(), Some(true));
    assert!(world.may_change_hero());
    assert!(flags(&world).is_empty(), "the create sent the flag set");
    assert!(
        shields(&world).is_empty(),
        "the create's word has no status"
    );
    enter(&mut world);
    world.area_step(&scene, &viewer);
    assert_eq!(shields(&world), [true]);
    assert_eq!(
        world.damage_body(&scene, &hit(body, 50.0), FIRST_TICK, Duration::ZERO),
        None
    );

    place(&mut world, &scene, outside(&scene), 0);
    leave(&mut world);
    world.area_step(&scene, &viewer);
    // The newer word supersedes the unsent one.
    assert_eq!(shields(&world), [false]);
    assert_eq!(world.in_spawn_room(), Some(false));
    assert!(!world.may_change_hero());
    world.area_step(&scene, &viewer);
    assert_eq!(flags(&world), [false]);
    let damage = world
        .damage_body(&scene, &hit(body, 50.0), FIRST_TICK, Duration::ZERO)
        .unwrap();
    assert_eq!(damage.dealt, 50.0);
    let hurt = world.health_share().unwrap();
    assert!(hurt < 1.0);

    let tracer = scene.heroes().find_hero("Tracer").unwrap().guid;
    pick(&mut world, &scene, &viewer, tracer);
    assert_eq!(world.hero(), Some(SOLDIER), "a pick outside is refused");
    assert_eq!(world.current_body(), Some(body));

    // Outside nothing heals him.
    let mut tick = FIRST_TICK;
    idle(&mut world, &mut scene, &viewer, &mut tick, 4);
    assert_eq!(world.health_share(), Some(hurt));

    // Back in the room.
    let (spawn, _) = scene
        .map()
        .spawn_point_in(0, 0, SpawnChoice::First)
        .unwrap();
    place(&mut world, &scene, spawn, 0);
    world.area_step(&scene, &viewer);
    // The newer flag supersedes the unsent one: the client gets it alone.
    assert_eq!(flags(&world), [true]);
    enter(&mut world);
    idle(&mut world, &mut scene, &viewer, &mut tick, 4);
    let healed = world.health_share().unwrap();
    assert!(healed > hurt, "{healed} after {hurt}");
}

/// The height his own explosion lifts the body in 20 ticks: an exploding
/// flight whose end pushes him 8 m/s up (`advance_projectiles`), then his
/// mover runs idle commands.
fn lift(
    world: &mut WorldDelivery,
    scene: &PreparedScene,
    viewer: &PlayerAppearance<'_>,
    tick: &mut u32,
) -> f64 {
    let ballistics = lucy_script::weapons::ProjectileBallistics {
        speed: 50.0,
        lifetime: 2.0,
        range: None,
        definition: None,
        direct: None,
        blast: None,
        actor_radii: lucy_script::weapons::ActorRadii::default(),
        body_continuations: 0,
        map_radius: 0.0,
        gravity: 0.0,
        stick: None,
        bounce: None,
        landing: None,
        unmodelled: Vec::new(),
        ray_profile: None,
    };
    let flight = ProjectileFlight::new(ballistics, [0.0; 3], [0.0, 0.0, 1.0], None).unwrap();
    let script = world.body_script.as_mut().unwrap();
    // This graphless, unleased push fixture has no actor or volley output.
    script.flights.push(PhysicalProjectile {
        token: None,
        shot: lucy_script::vm::ShotEvent {
            entity: script.id.entity,
            creator: script.id.entity,
            instance: 0,
            graph: 0,
            raw_state: 0,
            frame: *tick,
            time_ms: u64::from(*tick) * FRAME_MS,
            activation: 0,
            activation_ms: 0,
            ordinal: 0,
            spread: None,
        },
        index: 0,
        entity: None,
        flight,
    });
    let floor = world.mover.as_ref().unwrap().pose().position[1];
    world
        .advance_projectiles(*tick, |_, _, _, _| {
            Ok(Some(FlightEnd {
                point: [0.0; 3],
                exploded: true,
                travelled: 0.0,
                knockback: Some([0.0, 8.0, 0.0]),
            }))
        })
        .unwrap();
    rise(world, scene, viewer, tick, floor)
}

/// How far above `floor` the body rises in 20 ticks of idle commands.
fn rise(
    world: &mut WorldDelivery,
    scene: &PreparedScene,
    viewer: &PlayerAppearance<'_>,
    tick: &mut u32,
    floor: f64,
) -> f64 {
    let mut top = floor;
    for _ in 0..20 {
        *tick += 1;
        world.queue_commands(
            *tick,
            &[lucy_wire::commands::Command {
                frame: *tick,
                ..Default::default()
            }],
        );
        world.release_input(1);
        while world.has_input_work() {
            world
                .advance_input(scene, viewer, RETAIL_QUANTA, 64, None)
                .unwrap();
        }
        top = top.max(world.mover.as_ref().unwrap().pose().position[1]);
    }
    top - floor
}

/// The height an enemy's Helix Rocket (graph `0254` node 35's numbers)
/// lifts the body in 20 ticks, as the match runs it: it flies straight
/// down 0.8 m beside his feet and bursts on the ground, 0.4 m from his
/// capsule, within the 0.5 m knockback ring: the client's push (4 m/s away
/// along the ground, the line's vertical part × 6 m/s up, about 4.7 m/s
/// here, so about 0.6 m; before the client's formula, 4 + 6 m/s took him
/// over 1 m); the room's combat deals its hits, then hands its pushes to
/// the victim's mover (`apply_player_pushes`).
fn blasted(
    world: &mut WorldDelivery,
    scene: &mut PreparedScene,
    viewer: &PlayerAppearance<'_>,
    tick: &mut u32,
) -> f64 {
    use crate::combat::apply_player_pushes;
    use lucy_script::weapons::{
        Blast, DamageTags, HitDefinition, Knockback, PhysicalImpact, ProjectileBallistics,
    };
    let hit = |amount| HitDefinition {
        physical: PhysicalImpact::NONE,
        amount,
        loadout: None,
        critical: 1.0,
        falloff: None,
        tags: DamageTags::NONE,
        allies: false,
        damage: true,
        filter: None,
        aura: None,
        knockback: None,
    };
    let helix = ProjectileBallistics {
        speed: 50.0,
        lifetime: 2.0,
        range: None,
        definition: None,
        direct: Some(hit(40.0)),
        blast: Some(Blast {
            hit: hit(80.0),
            on_expiry: false,
            rings: vec![(1.0, 1.0), (3.0, 0.5)],
            self_damage: 0.5,
            aura: None,
            sight: Some(lucy_script::weapons::BLAST_SIGHT_PROFILE),
            self_knockback: 1.0,
            knockback: Some(Knockback {
                away: 4.0,
                upward: 6.0,
                lift: 0.0,
                away_rings: vec![(0.5, 1.0), (3.0, 0.75)],
                upward_rings: vec![(0.5, 1.0), (3.0, 0.25)],
            }),
        }),
        actor_radii: lucy_script::weapons::ActorRadii::default(),
        body_continuations: 0,
        map_radius: 0.0,
        gravity: 0.0,
        stick: None,
        bounce: None,
        landing: None,
        unmodelled: Vec::new(),
        ray_profile: None,
    };
    let enemy = Shooter {
        source: 0xa000_0201,
        owner: Some(0xa000_0200),
        team: 1,
        bot: false,
    };
    let target = world.combat_target(scene, 0).unwrap();
    let [x, y, z] = target.pose.feet;
    let mut combat = Combat::new(scene);
    combat.record_poses(scene, &[target], *tick);
    let mut flight =
        ProjectileFlight::new(helix, [x + 0.8, y + 0.3, z], [0.0, -1.0, 0.0], Some(*tick)).unwrap();
    let context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick: *tick + 1,
        now: Duration::ZERO,
    };
    let end = combat
        .step_projectile(
            scene,
            enemy,
            None,
            &mut flight,
            context,
            &mut Vec::new(),
            |_, _, _| false,
        )
        .unwrap();
    assert!(
        end.is_some_and(|end| end.exploded),
        "it bursts on the ground"
    );
    let floor = world.mover.as_ref().unwrap().pose().position[1];
    let mut stats = PlayerStats::default();
    let mut players = [CombatPlayer {
        entity: OWNER,
        world: Some(&mut *world),
        stats: &mut stats,
    }];
    apply_player_hits(
        scene,
        combat.take_player_hits(),
        &mut players,
        context.tick,
        Duration::ZERO,
    );
    apply_player_pushes(combat.take_player_pushes(), &mut players, Duration::ZERO);
    rise(world, scene, viewer, tick, floor)
}

/// An explosion pushes only a body it can hurt (the user, 2026-11-17): his
/// own Helix Rocket's knockback and an enemy's leave him standing, and
/// unhurt, in the spawn room, where the room's `0723` makes him
/// invulnerable (its status bit 0x4 also stops his client's own push), and
/// lift him out on the range, the enemy's through the room's combat as a
/// push on his mover, whose owner corrections his client follows (it
/// predicts no push from another's explosion).
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn explosions_push_him_only_outside_the_spawn_room() {
    let mut scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    let (spawn, _) = scene
        .map()
        .spawn_point_in(0, 0, SpawnChoice::First)
        .unwrap();
    place(&mut world, &scene, spawn, 0);
    world.area_step(&scene, &viewer);
    assert_eq!(world.in_spawn_room(), Some(true));
    enter(&mut world);
    let mut tick = FIRST_TICK;
    let lifted = lift(&mut world, &scene, &viewer, &mut tick);
    assert!(lifted.abs() < 0.01, "{lifted} m up in the room");
    let lifted = blasted(&mut world, &mut scene, &viewer, &mut tick);
    assert!(lifted.abs() < 0.01, "{lifted} m up in the room");
    assert_eq!(world.health_share(), Some(1.0));

    let outside = outside(&scene);
    place(&mut world, &scene, outside, 0);
    leave(&mut world);
    world.area_step(&scene, &viewer);
    assert_eq!(world.in_spawn_room(), Some(false));
    let lifted = lift(&mut world, &scene, &viewer, &mut tick);
    assert!(lifted > 1.0, "{lifted} m up on the range");
    place(&mut world, &scene, outside, 0);
    let lifted = blasted(&mut world, &mut scene, &viewer, &mut tick);
    assert!(lifted > 0.5, "{lifted} m up on the range");
    assert!(world.health_share().unwrap() < 1.0, "the burst hurts him");
}

/// A hero change in the room keeps the body where it stands and its
/// facing, not the spawn point.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn a_hero_change_in_the_room_keeps_position_and_yaw() {
    let scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    let (spawn, _) = scene
        .map()
        .spawn_point_in(0, 0, SpawnChoice::First)
        .unwrap();
    place(
        &mut world,
        &scene,
        [spawn[0] + 0.5, spawn[1], spawn[2] + 0.5],
        12345,
    );
    world.area_step(&scene, &viewer);
    assert_eq!(world.in_spawn_room(), Some(true));
    let before = world.mover.as_ref().unwrap().pose();
    let body = world.current_body();
    let tracer = scene.heroes().find_hero("Tracer").unwrap().guid;
    pick(&mut world, &scene, &viewer, tracer);
    assert_eq!(world.hero(), Some(tracer));
    assert_ne!(
        world.current_body(),
        body,
        "a different hero needs a new body"
    );
    let after = world.mover.as_ref().unwrap().pose();
    assert_eq!(after.position, before.position);
    assert_eq!(after.yaw, 12345);
}

/// A fall onto the Range's pit floor (-11 m) kills: the rules test the
/// capsule centre, 1.25 m above the feet of a standing Soldier: 76 (2.0 m,
/// pogo 0.5), so landing there puts it at -9.75 m. The body is its own
/// killer ("YOU DIED", a death on the board) and it comes back at the spawn
/// point after the Range's 3 s, not a moment before.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn a_fall_onto_the_catch_floor_kills_and_respawns_after_the_delay() {
    let scene = scene();
    assert_eq!(scene.kill_height(), Some(-11.0));
    // A centre over the lowest floor a player walks on (-5.25 m).
    assert_eq!(scene.fell_out([95.0, -4.0, 10.0], 1.25), None);
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    let body = world.current_body().unwrap();
    let id = world.body.unwrap().id;
    let instances: Vec<_> = world
        .body_script
        .as_ref()
        .unwrap()
        .runtime
        .snapshot()
        .unwrap()
        .instances
        .iter()
        .filter(|(_, instance)| {
            instance.parent.is_none() || matches!(instance.graph, 0x0b8b | 0x01cb)
        })
        .map(|(&id, instance)| (id, instance.graph))
        .collect();
    grant(&mut world, 300.0);
    // Feet on the pit floor, where a fall out of the range ends.
    place(&mut world, &scene, [95.0, -11.0, 10.0], 0);
    let (centre, above_feet) = world.body_centre().unwrap();
    assert!((above_feet - 1.25).abs() < 1e-6, "{above_feet}");
    assert_eq!(
        scene.fell_out(centre, above_feet),
        Some(FellOut::Environment)
    );

    let mut combat = Combat::new(&scene);
    combat.environment_kill(body, 0, FIRST_TICK + 20);
    let hits = combat.take_player_hits();
    assert_eq!(hits[0].amount, ENVIRONMENT_DAMAGE);
    let mut stats = PlayerStats::default();
    let now = Duration::from_secs(10);
    let (notices, _) = apply_player_hits(
        &scene,
        hits,
        &mut [CombatPlayer {
            entity: OWNER,
            world: Some(&mut world),
            stats: &mut stats,
        }],
        FIRST_TICK + 20,
        now,
    );
    assert_eq!(
        notices[0],
        [CombatNotice::Death {
            source: body,
            killed_by: false
        }]
    );
    assert!(world.body_dead());
    assert!(world.may_change_hero(), "the dead may change heroes");
    assert_eq!(scene.respawn_time(), Duration::from_secs(3));
    // The body's `0C8E` counts #384 down from #9575 = `06FD`'s 3 s (#2153;
    // no overtime #3392e, scale #9531e 1) a 16 ms frame at a time from the
    // death's frame, FIRST_TICK (the body ran none before): 3000 ms is past
    // on frame FIRST_TICK + 188 (187 frames make 2992 ms), when it sends
    // `0685`, and the respawn follows on the tick that ran that frame. The
    // input runs the body's frames in order, one a tick, whatever the
    // commands' frames.
    let mut tick = FIRST_TICK + 20;
    // Say his last pose alive went to him. His dead body's mover stands
    // while its script runs his commands: no pose follows, and the ack
    // follows the commands run (the newest waits a tick in the buffer),
    // not the sent pose.
    let script = world.body_script.as_mut().unwrap();
    let corrections = script.corrections.as_mut().unwrap();
    corrections.record(Movement {
        frame: Some(FIRST_TICK),
        ..Movement::default()
    });
    let last = corrections.candidate(FIRST_TICK, true).unwrap();
    assert!(corrections.sent(&last));
    assert_eq!(
        respawn_frame(&mut world, &scene, &viewer, &mut tick, 20),
        None
    );
    let run = world.command_ack(tick);
    assert_eq!(run, tick - 1);
    let script = world.body_script.as_ref().unwrap();
    let corrections = script.corrections.as_ref().unwrap();
    assert!(corrections.candidate(tick, true).is_none());
    assert_eq!(corrections.command_ack(tick, Some(run), None), run);
    assert_eq!(
        respawn_frame(&mut world, &scene, &viewer, &mut tick, 380),
        Some(FIRST_TICK + 188)
    );
    // The same possessed body keeps the 300 granted and the 5 of each
    // 1 s Wait of `0B8B`'s loop the dead body ran in 188 frames (3.008 s).
    assert_eq!(world.current_body(), Some(body));
    assert_eq!(world.body.unwrap().id, id);
    // A death and a respawn as the same hero leave no hero behind.
    assert_eq!(world.take_heroes_left(), []);
    assert!(!world.body_dead());
    assert_eq!(world.health_share(), Some(1.0));
    let snapshot = world
        .body_script
        .as_ref()
        .unwrap()
        .runtime
        .snapshot()
        .unwrap();
    for (id, graph) in instances {
        assert_eq!(
            snapshot.instances.get(&id).map(|instance| instance.graph),
            Some(graph)
        );
    }
    assert_eq!(
        snapshot.variables.get(&lucy_script::bot::DEAD_FLAG),
        Some(&ScriptValue::Bool(false))
    );
    let camera = snapshot
        .instances
        .values()
        .find(|instance| instance.graph == 0x01cb)
        .unwrap();
    for state in [14, 30] {
        assert!(!camera.states.get(&state).is_some_and(|state| state.active));
    }
    assert_eq!(charge(&world), 315.0);
    let (spawn, _) = scene
        .map()
        .spawn_point_in(0, 0, SpawnChoice::First)
        .unwrap();
    let back = world.body_position().unwrap();
    assert!((back[0] - spawn[0]).abs() < 0.01 && (back[2] - spawn[2]).abs() < 0.01);
    // The surviving body takes the revive message (`0013.025`, `00C6` on):
    // `01CA` raises the respawn line `05D8` on the controller 1.5 s later,
    // which Soldier: 76's set answers with stimulus `002C`, once.
    let mut said = Vec::new();
    for index in 1..=120 {
        let tick = tick + index;
        world.queue_commands(
            tick,
            &[Command {
                frame: tick,
                ..Command::default()
            }],
        );
        world.release_input(1);
        while world.has_input_work() {
            world
                .advance_input(&scene, &viewer, RETAIL_QUANTA, 64, None)
                .unwrap();
        }
        said.extend(
            world
                .take_voice_lines(tick)
                .into_iter()
                .map(|line| (line.speaker, line.stimulus, line.audience)),
        );
    }
    assert_eq!(
        said,
        [(world.current_body().unwrap(), 0x0ee0_0000_0000_002c, None)]
    );
}

/// An enemy's Helix Rocket throws the body up (`blasted`); once it has
/// landed on the range, the knock credits no later fall (the tick's
/// environment kills dealt, `apply_player_pushes` forgets it). A second
/// rocket throws it up again, and before it lands it falls onto the pit
/// floor: the environment's kill is the enemy's (`KnockCredit`). The victim
/// gets "YOU WERE KILLED BY" naming the enemy's body, which his body's death
/// names too (the "died" message's killer, the kill feed line's `03E9`),
/// and an Environmental Death; the enemy gets the elimination with its final
/// blow, an Environmental Kill and the health the body had left as damage
/// done. The Workshop's events see the same: damage from the enemy that
/// killed in the environment, then his final blow.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn a_fall_after_an_enemys_knock_is_the_enemys_kill() {
    const ENEMY: u32 = 0xa000_0200;
    let mut scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    let outside = outside(&scene);
    place(&mut world, &scene, outside, 0);
    world.area_step(&scene, &viewer);
    assert_eq!(world.in_spawn_room(), Some(false));
    let body = world.current_body().unwrap();
    let mut tick = FIRST_TICK;
    let now = Duration::from_secs(5);
    let lifted = blasted(&mut world, &mut scene, &viewer, &mut tick);
    assert!(lifted > 0.5, "{lifted} m up on the range");
    assert_eq!(
        world.knocked_by(body, now).map(|by| by.source),
        Some(ENEMY | 1)
    );
    // Each tick ends with the pushes, which first forget a knock the body
    // landed from.
    let settle = |world: &mut WorldDelivery| {
        crate::combat::apply_player_pushes(
            Vec::new(),
            &mut [CombatPlayer {
                entity: OWNER,
                world: Some(world),
                stats: &mut PlayerStats::default(),
            }],
            now,
        );
    };
    let floor = world.mover.as_ref().unwrap().pose().position[1];
    for _ in 0..5 {
        rise(&mut world, &scene, &viewer, &mut tick, floor);
    }
    settle(&mut world);
    assert_eq!(world.knocked_by(body, now), None, "it landed");

    place(&mut world, &scene, outside, 0);
    blasted(&mut world, &mut scene, &viewer, &mut tick);
    settle(&mut world);
    assert!(world.knocked_by(body, now).is_some(), "still in the air");
    let left = world
        .body_script
        .as_ref()
        .and_then(|script| script.runtime.vitals())
        .unwrap()
        .total();
    assert!(left > 0.0 && world.health_share().unwrap() < 1.0, "{left}");
    // Feet on the pit floor, where a fall out of the range ends.
    place(&mut world, &scene, [95.0, -11.0, 10.0], 0);
    let mut combat = Combat::new(&scene);
    combat.environment_kill(body, 0, tick);
    let (mut stats, mut enemy_stats) = (PlayerStats::default(), PlayerStats::default());
    let (notices, events) = apply_player_hits(
        &scene,
        combat.take_player_hits(),
        &mut [
            CombatPlayer {
                entity: OWNER,
                world: Some(&mut world),
                stats: &mut stats,
            },
            CombatPlayer {
                entity: ENEMY,
                world: None,
                stats: &mut enemy_stats,
            },
        ],
        tick,
        now,
    );
    assert_eq!(
        notices[0],
        [CombatNotice::Death {
            source: ENEMY | 1,
            killed_by: true
        }]
    );
    assert_eq!(
        notices[1],
        [CombatNotice::Elimination {
            killer: ENEMY | 1,
            victim: body,
            assist: false
        }]
    );
    assert_eq!(world.death.map(|death| death.killer), Some(ENEMY | 1));
    let board = *scene.board_stats();
    assert_eq!(stats.value(board.deaths), 1.0);
    assert_eq!(stats.value(ENVIRONMENTAL_DEATHS), 1.0);
    for stat in [board.eliminations, FINAL_BLOWS, ENVIRONMENTAL_KILLS] {
        assert_eq!(enemy_stats.value(stat), 1.0, "{stat:#x}");
    }
    assert_eq!(enemy_stats.value(board.hero_damage), left);
    assert_eq!(
        events,
        [
            PlayerEvent::Damage {
                attacker: Some(ENEMY),
                victim: OWNER,
                dealt: left,
                critical: false,
                environment: true,
                direction: None,
                killed: true,
                loadout: None,
            },
            PlayerEvent::Elimination {
                player: ENEMY,
                victim: OWNER,
                final_blow: true,
            },
        ]
    );
}

/// A retired source has no world or body membership to look up. Its
/// captured participant still receives damage and later elimination credit.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn damage_from_a_retired_body_keeps_participant_credit() {
    const ATTACKER: u32 = 0xa000_0200;
    const RETIRED_BODY: u32 = 0x9012_3456;
    let scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    place(&mut world, &scene, outside(&scene), 0);
    world.area_step(&scene, &viewer);
    let body = world.current_body().unwrap();
    let (mut stats, mut attacker_stats) = (PlayerStats::default(), PlayerStats::default());
    let at = Duration::from_secs(5);
    let mut damage = hit(body, 1.0);
    damage.shooter = Shooter {
        source: RETIRED_BODY,
        owner: Some(ATTACKER),
        team: 1,
        bot: false,
    };
    let (_, events) = apply_player_hits(
        &scene,
        vec![damage],
        &mut [
            CombatPlayer {
                entity: OWNER,
                world: Some(&mut world),
                stats: &mut stats,
            },
            CombatPlayer {
                entity: ATTACKER,
                world: None,
                stats: &mut attacker_stats,
            },
        ],
        FIRST_TICK,
        at,
    );
    assert!(matches!(
        events.as_slice(),
        [PlayerEvent::Damage {
            attacker: Some(ATTACKER),
            dealt: 1.0,
            killed: false,
            ..
        }]
    ));
    assert_eq!(attacker_stats.value(scene.board_stats().hero_damage), 1.0);
    assert_eq!(world.recent_attackers(body, at), [ATTACKER]);

    // A later self-kill has no enemy final blow, but credits the recorded
    // participant's recent damage even though its source body is absent.
    damage.amount = ENVIRONMENT_DAMAGE;
    damage.shooter = Shooter {
        source: body,
        owner: Some(OWNER),
        team: 0,
        bot: false,
    };
    let (notices, _) = apply_player_hits(
        &scene,
        vec![damage],
        &mut [
            CombatPlayer {
                entity: OWNER,
                world: Some(&mut world),
                stats: &mut stats,
            },
            CombatPlayer {
                entity: ATTACKER,
                world: None,
                stats: &mut attacker_stats,
            },
        ],
        FIRST_TICK + 1,
        at + Duration::from_millis(16),
    );
    assert!(world.body_dead());
    assert_eq!(attacker_stats.value(scene.board_stats().eliminations), 1.0);
    assert_eq!(attacker_stats.value(FINAL_BLOWS), 0.0);
    assert_eq!(
        notices[0],
        [CombatNotice::Death {
            source: body,
            killed_by: false
        }]
    );
}

/// Watchpoint: Gibraltar has no damage areas and no catch floor: a body that
/// falls off it dies when its capsule centre enters one of its kill volumes,
/// 4 m slabs a few metres below its lowest floor. The safety net, 20 m under
/// the map's lowest triangle (about -63.5 m), catches only what they miss.
#[test]
#[ignore = "requires a derived 104319 pack and the install (Gibraltar's collision)"]
fn a_fall_off_gibraltar_dies_in_its_kill_volume() {
    const GIBRALTAR: u64 = 0x0800_0000_0000_0184;
    let runtime = lucy_testkit::runtime_dir();
    let assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
    let map = lucy_content::maps::MapCatalog::load(runtime.join("data"))
        .unwrap()
        .game_map(
            GIBRALTAR,
            crate::match_flow::ESCORT,
            "Escort",
            false,
            &[6, 6],
        )
        .unwrap();
    let scene = assets.prepare(map).unwrap();
    assert_eq!(scene.kill_height(), None);
    // A standing centre (1.25 m up) over the lowest floor the AI walks on
    // (-10.84 m) is safe.
    assert_eq!(scene.fell_out([33.375, -9.59, -104.625], 1.25), None);
    // The slab under the drop by the first checkpoint: top -11.72 m, so the
    // feet are at -12.97 m when the centre enters it.
    assert_eq!(scene.fell_out([100.7, -11.6, 58.4], 1.25), None);
    assert_eq!(
        scene.fell_out([100.7, -11.8, 58.4], 1.25),
        Some(FellOut::Environment)
    );
    // Under the slab, above the net: alive; below the net: dead.
    assert_eq!(scene.fell_out([100.7, -70.0, 58.4], 1.25), None);
    assert_eq!(
        scene.fell_out([100.7, -90.0, 58.4], 1.25),
        Some(FellOut::BelowMap)
    );
}

/// Watchpoint: Gibraltar's 26 team walls (`0FA8`, 13 each of `1C90` and
/// `1C91`) run whole in Escort, each with its definition's team in v1777
/// (0 for `1C90`, 1 for `1C91`, the team its mesh stops), and stand off
/// in a match on the Rust flow, which sends no `0845`. Given `0845`, the
/// 13 whose entry condition holds begin state 3; a wall
/// stands in the movers' world exactly when its script runs state 3 and is
/// complete (its frames say so too). State 3's state 6 takes its
/// conditional target tag (`#1777 == TeamBlue ? 02B3 : 02B4`), so those
/// 13 stand.
#[test]
#[ignore = "requires a derived 104319 pack and the install (Gibraltar's collision)"]
fn gibraltars_team_walls_stand_while_their_scripts_run_state_3() {
    const GIBRALTAR: u64 = 0x0800_0000_0000_0184;
    const WALL_MESSAGE: u64 = 0x0240_0000_0000_0845;
    const WALL_GRAPH: u32 = 0x0FA8;
    const WALL_TEAM: u32 = 1777;
    let runtime = lucy_testkit::runtime_dir();
    let assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
    let map = lucy_content::maps::MapCatalog::load(runtime.join("data"))
        .unwrap()
        .game_map(
            GIBRALTAR,
            crate::match_flow::ESCORT,
            "Escort",
            false,
            &[6, 6],
        )
        .unwrap();
    let mut scene = assets.prepare(map).unwrap();
    // The team walls among the placeables' models, and whether each stands.
    let team_walls = |scene: &PreparedScene| -> Vec<(u32, bool)> {
        scene
            .placeable_bodies()
            .filter(|&(_, team_wall, _)| team_wall)
            .map(|(entity, _, on)| (entity, on))
            .collect()
    };
    let walls: Vec<u32> = team_walls(&scene)
        .iter()
        .map(|&(entity, _)| entity)
        .collect();
    assert_eq!(walls.len(), 26);
    let mut tick = FIRST_TICK;
    for _ in 0..5 {
        scene.advance_placed(tick, &[]);
        tick += 1;
    }
    // The wall's `0FA8` instance and whether its state 3 runs.
    let wall_state = |scene: &PreparedScene, entity: u32| {
        let placed = scene
            .placed_scripts()
            .world()
            .unwrap()
            .entity(entity)
            .unwrap();
        let instance = placed
            .snapshot()
            .unwrap()
            .instances
            .values()
            .find(|instance| instance.graph == WALL_GRAPH)
            .unwrap();
        let on = instance.states.get(&3).is_some_and(|state| state.active);
        (
            instance.variables.get(&WALL_TEAM).cloned(),
            on,
            placed.complete(),
        )
    };
    for placed in scene.server_placeables() {
        let Some(team) = (match placed.definition {
            0x0400_0000_0000_1C90 => Some(0),
            0x0400_0000_0000_1C91 => Some(1),
            _ => None,
        }) else {
            assert!(!walls.contains(&placed.entity()));
            continue;
        };
        assert!(walls.contains(&placed.entity()));
        assert_eq!(
            wall_state(&scene, placed.entity()),
            (Some(ScriptValue::Integer(team)), false, true),
            "{:X}",
            placed.entity()
        );
    }
    assert!(team_walls(&scene).iter().all(|&(_, on)| !on));
    {
        let (_, placed) = scene.message_recipients(tick);
        for &entity in &walls {
            placed.receive_message(&GameMessage {
                sender: lucy_wire::entity::GAME_MODE_ENTITY,
                target: entity,
                message: WALL_MESSAGE,
                parameters: Variables::new(),
            });
        }
    }
    scene.advance_placed(tick, &[]);
    let mut begun = 0;
    for (entity, on) in team_walls(&scene) {
        let (_, state_3, complete) = wall_state(&scene, entity);
        begun += usize::from(state_3);
        assert_eq!(on, state_3 && complete, "{entity:X}");
    }
    assert_eq!(begun, 13);
    assert_eq!(team_walls(&scene).iter().filter(|&&(_, on)| on).count(), 13);
}

/// A pick while dead waits for the respawn, which plays the new hero, his
/// ultimate charge from 0 (the old hero's isn't kept, as on a hero change).
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn a_pick_while_dead_takes_the_respawn() {
    let scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    let body = world.current_body().unwrap();
    grant(&mut world, 300.0);
    place(&mut world, &scene, outside(&scene), 0);
    world.area_step(&scene, &viewer);
    world
        .damage_body(
            &scene,
            &hit(body, ENVIRONMENT_DAMAGE),
            FIRST_TICK,
            Duration::ZERO,
        )
        .unwrap();
    let tracer = scene.heroes().find_hero("Tracer").unwrap().guid;
    pick(&mut world, &scene, &viewer, tracer);
    assert_eq!(world.hero(), Some(SOLDIER), "still dead");
    // `0C8E`'s 3 s count (as in the fall test): 188 frames.
    let mut tick = FIRST_TICK;
    assert_eq!(
        respawn_frame(&mut world, &scene, &viewer, &mut tick, 400),
        Some(FIRST_TICK + 188)
    );
    assert_eq!(world.hero(), Some(tracer));
    assert_ne!(world.current_body(), Some(body));
    assert_eq!(charge(&world), 0.0);
    // The respawn as the hero he picked leaves Soldier: 76 behind.
    assert_eq!(world.take_heroes_left(), [(OWNER, SOLDIER)]);
}

/// In overtime the mode entity's #3392e is on for the body's `0C8E`, whose
/// st34 makes the count 3 s longer, and the respawn waits for it.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn overtime_makes_0c8e_count_three_seconds_more() {
    let scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    world.set_overtime(true);
    let body = world.current_body().unwrap();
    place(&mut world, &scene, outside(&scene), 0);
    world.area_step(&scene, &viewer);
    world
        .damage_body(
            &scene,
            &hit(body, ENVIRONMENT_DAMAGE),
            FIRST_TICK,
            Duration::ZERO,
        )
        .unwrap();
    // #9575 = max((#2153 3 s + 3 s) × #9531e 1, …) = 6 s from the death's
    // frame FIRST_TICK: reached on frame FIRST_TICK + 375 (375 × 16 ms =
    // 6000 ms), 187 frames later than without overtime.
    let mut tick = FIRST_TICK;
    assert_eq!(
        respawn_frame(&mut world, &scene, &viewer, &mut tick, 800),
        Some(FIRST_TICK + 375)
    );
}

/// The map's server-owned placeables are created from the map after the
/// loading list, the player and the mode, before the bots: on the Practice
/// Range its 26 (the spawn room, the six barriers in the three doorways, the
/// Training Partner console and pad, ...), none of them with an identifier.
/// The four moving platforms (definition `0516`: 129, 194, 271, 403) and
/// the three doors (358, 479, 480) are created in the client's hitscan
/// group (component 26 = 0x10000); the others carry no components.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn the_server_placeables_follow_the_player_and_the_mode() {
    let scene = scene();
    let mode = ModeRunner::start(&scene, 0, Vec::new());
    assert!(mode.holds_rooms(), "{:?}", mode.gaps());
    let card = PlayerCard::default();
    let updates = scene.initial_world(&viewer(&card)).unwrap();
    let creates: Vec<(u32, &Vec<lucy_wire::entity::Component>)> = updates
        .iter()
        .filter_map(|update| match &update.operation {
            Some(Operation::Placeable(index, components, movement)) => {
                assert_eq!(
                    movement.is_some(),
                    [358, 479, 480].contains(index),
                    "{update:?}"
                );
                Some((update.entity & 0x7FFF_FFFF, components))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        creates
            .iter()
            .map(|(entity, _)| *entity)
            .collect::<Vec<_>>(),
        [
            0x88, 0x22e, 0x234, 0x289, // the loading list
            126, 129, 137, 150, 185, 188, 194, 199, 204, 243, 267, 271, 340, 358, 398, 400, 403,
            415, 416, 424, 479, 480, 482, 548, 586, 590,
        ]
    );
    let moving: Vec<u32> = creates
        .iter()
        .filter(|(_, components)| !components.is_empty())
        .map(|(entity, components)| {
            assert_eq!(**components, [filter_component(MOVING_KINDS)]);
            *entity
        })
        .collect();
    assert_eq!(moving, [129, 194, 271, 358, 403, 479, 480]);
    // The 4 loading placeables, the player and the mode come first.
    assert_eq!(updates[6].entity, 0x8000_0000 | 126);
}

/// Each map and mode gets its own server placeables: Rialto's 224 in
/// Escort, and in Assault Volskaya's 159 less the 8 whose identifier
/// `2962` only modes `1D`, `1E`, `59` and `70` list (its four `00F6`
/// barriers, 1100 among them, and four `0D73` frames). Component-28 creates
/// carry their placement at frame 0, including the lift, the shape-less
/// robot and Rialto's payload 1629; so do the collision doors (`0D32`),
/// which their own mode graph controls: `0F4A` runs both modes.
#[test]
#[ignore = "requires a derived 104319 pack and the install (Rialto's and Volskaya's collision)"]
fn rialto_and_volskaya_get_their_server_placeables() {
    const RIALTO: u64 = 0x0800_0000_0000_0871;
    const VOLSKAYA: u64 = 0x0800_0000_0000_01DB;
    let runtime = lucy_testkit::runtime_dir();
    let assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
    let catalog = lucy_content::maps::MapCatalog::load(runtime.join("data")).unwrap();
    let card = PlayerCard::default();
    for (map, mode, name, server) in [
        (RIALTO, crate::match_flow::ESCORT, "Escort", 224),
        (VOLSKAYA, crate::match_flow::ASSAULT, "Assault", 151),
    ] {
        let map = catalog.game_map(map, mode, name, false, &[6, 6]).unwrap();
        let loading = map.placeables.len();
        let scene = assets.prepare(map).unwrap();
        let runner = ModeRunner::start(&scene, 0, Vec::new());
        assert!(runner.holds_rooms(), "{name}: {:?}", runner.gaps());
        let creates: Vec<(u32, Option<Box<Movement>>)> = scene
            .initial_world(&viewer(&card))
            .unwrap()
            .into_iter()
            .filter_map(|update| match update.operation {
                Some(Operation::Placeable(_, _, movement)) => {
                    Some((update.entity & 0x7FFF_FFFF, movement))
                }
                _ => None,
            })
            .collect();
        assert_eq!(creates.len(), loading + server, "{name}");
        assert!(!creates.iter().any(|(entity, _)| *entity == 1100), "{name}");
        let placed: Vec<_> = creates
            .into_iter()
            .filter_map(|(entity, movement)| Some((entity, *movement?)))
            .collect();
        let expected: &[u32] = if name == "Assault" {
            &[437, 565, 574, 848, 1361, 1474, 1931, 1945]
        } else {
            &[
                354, 370, 404, 832, 1029, 1279, 1309, 1474, 1547, 1629, 1920, 1924,
            ]
        };
        assert_eq!(
            placed.iter().map(|(entity, _)| *entity).collect::<Vec<_>>(),
            expected,
            "{name}"
        );
        assert!(
            placed
                .iter()
                .all(|(_, movement)| movement.input_frame == Some(lucy_wire::entity::NO_INPUT))
        );
        if name == "Assault" {
            let movement = |id| &placed.iter().find(|(entity, _)| *entity == id).unwrap().1;
            assert_eq!(
                movement(1931),
                &Movement {
                    position: [-64.6845703125, -1.9619140625, 53.1904296875],
                    yaw: -5696,
                    input_frame: Some(lucy_wire::entity::NO_INPUT),
                    ..Movement::default()
                }
            );
            assert_eq!(
                movement(1474).position,
                [-94.298828125, -2.361328125, 49.2373046875]
            );
            assert_eq!(movement(437).position, [-147.373046875, -4.99609375, 17.0]);
        }
    }
}

/// The final runner, not the mode's name or a Workshop host alone, decides
/// whether collision doors can leave the origin. Every mode is checked on
/// a real map with authored `0D32` hulls; the other component-39 models are
/// outside this gate. Individual graph gaps remain visible in the audit.
#[test]
#[ignore = "requires a derived 104319 pack and the install (mode maps' collision)"]
fn the_selected_mode_runner_controls_collision_door_placement() {
    use crate::match_flow::{
        ASSAULT, ASSAULT_TEST, CONTROL, DEATHMATCH, ELIMINATION, ESCORT, HYBRID, SKIRMISH,
        TEAM_DEATHMATCH,
    };
    let runtime = lucy_testkit::runtime_dir();
    let assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
    let catalog = lucy_content::maps::MapCatalog::load(runtime.join("data")).unwrap();
    let card = PlayerCard::default();
    for (map, mode, name, count) in [
        (0x0800_0000_0000_005b, ASSAULT, "Assault", 5),
        (0x0800_0000_0000_0184, ESCORT, "Escort", 9),
        (0x0800_0000_0000_00d4, HYBRID, "Hybrid", 11),
        (0x0800_0000_0000_005b, SKIRMISH, "Skirmish", 5),
        (0x0800_0000_0000_04b7, CONTROL, "Control", 12),
        (0x0800_0000_0000_06d1, ELIMINATION, "Elimination", 4),
        (0x0800_0000_0000_005b, DEATHMATCH, "Deathmatch", 5),
        (0x0800_0000_0000_005b, TEAM_DEATHMATCH, "Team Deathmatch", 5),
        (0x0800_0000_0000_005b, ASSAULT_TEST, "Assault Test", 5),
    ] {
        let free_for_all = mode == DEATHMATCH;
        let sizes: &[u8] = if free_for_all { &[2] } else { &[1, 1] };
        let map = catalog
            .game_map(map, mode, name, free_for_all, sizes)
            .unwrap();
        let scene = assets.prepare(map).unwrap();
        let doors: Vec<_> = scene
            .server_placeables()
            .iter()
            .filter(|placed| placed.mode_door)
            .collect();
        assert_eq!(doors.len(), count, "{name}");
        for workshop in [false, true] {
            let runner = if workshop {
                ModeRunner::workshop(&scene, 0, Vec::new())
            } else {
                Some(ModeRunner::start(&scene, 0, Vec::new()))
            };
            let own_graph = runner.as_ref().is_some_and(ModeRunner::holds_rooms);
            if !workshop {
                match mode {
                    ASSAULT | ESCORT | HYBRID | SKIRMISH => {
                        assert!(own_graph, "{name}: {:?}", runner.as_ref().unwrap().gaps())
                    }
                    _ => {}
                }
            }
            // 29A6 is absent from this build's bundle. Workshop can still
            // host its actions on 0CBB, but that host does not control doors.
            if workshop && mode == ASSAULT_TEST {
                assert!(runner.as_ref().is_some_and(ModeRunner::graph_driven));
                assert!(!own_graph);
            }
            eprintln!(
                "{name}, workshop={workshop}: own_graph={own_graph}, graph_driven={}, gaps={:?}",
                runner.as_ref().is_some_and(ModeRunner::graph_driven),
                runner.as_ref().and_then(ModeRunner::gaps)
            );
            let appearance = PlayerAppearance {
                team: if free_for_all {
                    crate::instance::FREE_FOR_ALL_TEAM
                } else {
                    0
                },
                ..viewer(&card)
            };
            let updates = scene.initial_world(&appearance).unwrap();
            for door in &doors {
                let movement = updates
                    .iter()
                    .find_map(|update| {
                        (update.entity == door.entity()).then_some(&update.operation)
                    })
                    .and_then(|operation| match operation {
                        Some(Operation::Placeable(_, _, movement)) => Some(movement),
                        _ => None,
                    })
                    .expect("the classified door has a create");
                assert_eq!(
                    movement.is_some(),
                    own_graph,
                    "{name}, workshop={workshop}, door {}",
                    door.placeable
                );
                if let Some(movement) = movement {
                    let place = door.state_place.unwrap();
                    assert_eq!(movement.position, place.position);
                    assert_eq!(
                        (movement.yaw, movement.euler_pitch, movement.euler_roll),
                        (place.yaw, place.pitch, place.roll)
                    );
                    assert_eq!(movement.input_frame, Some(lucy_wire::entity::NO_INPUT));
                }
            }
        }
    }
}

/// A door's doorway: the middle of its shut hulls, at the height of its
/// place on the floor, its width and the way through it over the ground.
struct Doorway {
    placeable: u32,
    centre: [f64; 3],
    width: f64,
    normal: [f64; 2],
}

/// The doorways of the doors (graph `0D32`) of the map `map` whose hulls
/// hang on the model's animated nodes, and reach down to its floor (one of
/// Junkertown's, `1CA8`, is a crane's load 8 m below its place).
fn doorways(areas: &serde_json::Value, map: u64) -> Vec<Doorway> {
    const DOOR: u64 = 0x0D32;
    let axis = |value: &serde_json::Value| value.as_f64().unwrap();
    let placed = &areas["maps"][format!("0x{map:016X}")]["server_placeables"];
    let mut ways = Vec::new();
    for door in placed.as_array().unwrap() {
        let bindings = ["overrides", "extra"].map(|list| door["script"][list].as_array());
        let runs_door = bindings
            .into_iter()
            .flatten()
            .flatten()
            .any(|binding| binding["graph"] == DOOR);
        let definition = door["definition"].as_str().unwrap();
        let model = match door["model_look"].as_str() {
            Some(look) => format!("{definition}/{look}"),
            None => definition.to_owned(),
        };
        let Some(shapes) = areas["models"][&model].as_array().filter(|_| runs_door) else {
            continue;
        };
        let mut low = [f64::INFINITY; 3];
        let mut high = [f64::NEG_INFINITY; 3];
        for vertex in shapes
            .iter()
            .filter(|shape| shape["category"] == 0x1000 && shape["node"].is_number())
            .filter_map(|shape| shape["vertices"].as_array())
            .flatten()
        {
            for (index, value) in vertex.as_array().unwrap().iter().enumerate() {
                low[index] = low[index].min(axis(value));
                high[index] = high[index].max(axis(value));
            }
        }
        if low[0] > high[0] || low[1] > 1.0 || high[1] < 1.0 {
            continue;
        }
        // The doors stand upright: a turn about the height alone.
        let turn = 2.0 * axis(&door["rotation"][1]).atan2(axis(&door["rotation"][3]));
        let (sin, cos) = turn.sin_cos();
        let turned = |x: f64, z: f64| [x * cos + z * sin, z * cos - x * sin];
        let [x, z] = turned((low[0] + high[0]) / 2.0, (low[2] + high[2]) / 2.0);
        ways.push(Doorway {
            placeable: door["placeable"].as_u64().unwrap() as u32,
            centre: [
                axis(&door["position"][0]) + x,
                axis(&door["position"][1]),
                axis(&door["position"][2]) + z,
            ],
            width: (high[0] - low[0]).max(high[2] - low[2]),
            normal: if high[0] - low[0] < high[2] - low[2] {
                turned(1.0, 0.0)
            } else {
                turned(0.0, 1.0)
            },
        });
    }
    ways
}

/// Every collision door of these maps (graph `0D32`) stops a hero while it
/// is shut and lets him through once the mode's `0702` {`03C5` true} opened
/// it, whichever spawn room or gate it is: a body walks straight at the
/// doorway from either side, in its middle and a quarter of its width to
/// each side. An open door must let through whom the doorway lets through
/// without its door (before the mode places the doors): the map itself lets
/// no one into King's Row's 787 from one side. Not every one is a door to
/// walk through: King's Row's 1243 (`20A9`) is a road block 1.3 m high that
/// sinks into the road, and starts sunk. The doorway is where the door's
/// own hulls stand in the closed model; Junkertown's two gates (`1CA3`,
/// `1E68`) have hulls on no node, which their clips don't move: they stand
/// at the track's sides, open or shut.
#[test]
#[ignore = "requires a derived 104319 pack and the install (three maps' collision)"]
fn an_open_door_lets_a_body_through_and_a_shut_one_stops_it() {
    use crate::match_flow::{ESCORT, HYBRID};
    use lucy_script::{mode::EVERY_ENTITY, wire::Value};
    use lucy_wire::commands::Command;

    const CLIP_SECONDS: f64 = 20.0;
    let runtime = lucy_testkit::runtime_dir();
    let assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_collision_build(install_collision_build(lucy_testkit::game_dir()));
    let catalog = lucy_content::maps::MapCatalog::load(runtime.join("data")).unwrap();
    let areas = lucy_testkit::runtime_json("data/game_map_areas_174.json");
    let mut wrong = Vec::new();
    for (map, mode, name) in [
        (0x0800_0000_0000_0184, ESCORT, "Gibraltar"),
        (0x0800_0000_0000_00d4, HYBRID, "King's Row"),
        (0x0800_0000_0000_0756, ESCORT, "Junkertown"),
    ] {
        let ways = doorways(&areas, map);
        assert!(!ways.is_empty(), "{name}");
        let map = catalog.game_map(map, mode, name, false, &[6, 6]).unwrap();
        let mut scene = assets.prepare(map).unwrap();
        let body = scene.heroes().get(SOLDIER).unwrap().body;
        let walk = |scene: &PreparedScene, way: &Doorway, side: f64, across: f64| {
            let [nx, nz] = way.normal.map(|axis| axis * side);
            let from = [
                way.centre[0] - 1.5 * nx + across * way.width * nz,
                way.centre[1] + 0.1,
                way.centre[2] - 1.5 * nz - across * way.width * nx,
            ];
            let yaw = (nx.atan2(nz) * 65_536.0 / std::f64::consts::TAU).round() as i32;
            let mut mover = scene.player_mover_at(body, 1, from, yaw).unwrap();
            for frame in 1..=60 {
                let command = Command {
                    frame,
                    yaw,
                    forward: 127,
                    ..Command::default()
                };
                let mut poses = mover.pending_poses(command);
                mover
                    .step_pending(
                        scene.movement_index(),
                        &mut poses,
                        0.016,
                        usize::MAX,
                        |_, _| {},
                    )
                    .unwrap();
            }
            let feet = mover.pose().position;
            (feet[0] - way.centre[0]) * nx + (feet[2] - way.centre[2]) * nz
        };
        let sides = [1.0, -1.0];
        let past = |scene: &PreparedScene, way: &Doorway, side: f64| {
            [-0.25, 0.0, 0.25]
                .map(|across| walk(scene, way, side, across))
                .into_iter()
                .fold(f64::NEG_INFINITY, f64::max)
        };
        let clear: Vec<_> = ways
            .iter()
            .map(|way| sides.map(|side| past(&scene, way, side) > 1.0))
            .collect();
        for (way, clear) in ways.iter().zip(&clear) {
            assert!(
                clear.contains(&true),
                "{name}: no way through {}",
                way.placeable
            );
        }
        let mode = ModeRunner::start(&scene, 0, Vec::new());
        assert!(mode.holds_rooms(), "{name}: {:?}", mode.gaps());
        let mut reach = HeldReach::default();
        let mut tick = 0;
        for open in [false, true] {
            let held = [GameMessage {
                sender: lucy_wire::entity::GAME_MODE_ENTITY,
                target: EVERY_ENTITY,
                message: 0x0240_0000_0000_0702,
                parameters: [(0x03C5, Value::Bool(open))].into_iter().collect(),
            }];
            for _ in 0..crate::ai::ticks(CLIP_SECONDS) {
                tick += 1;
                let (_, placed) = scene.message_recipients(tick);
                deliver_held(&held, &mut reach, &mut [placed]);
                scene.advance_placed(tick, &[]);
            }
            let (_, placed) = scene.message_recipients(tick);
            deliver_held(&[], &mut reach, &mut [placed]);
            for (way, clear) in ways.iter().zip(&clear) {
                for (side, clear) in sides.into_iter().zip(clear) {
                    let past = past(&scene, way, side);
                    if (past > 1.0) != (open && *clear) {
                        wrong.push(format!(
                            "{name}: door {} at {:.1?}, open {open}, side {side}: {past:.2} m past it",
                            way.placeable, way.centre
                        ));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Zarya's Projected Barrier holds another's body Invincible from her own
/// graph (`025C` rid37, `STU_D07EBF01` on #536): with the match's
/// Invincible set naming his body, a hit leaves his pools whole and his
/// graphs take it as a contact (`00C8.025`) alone, which the barrier's aura
/// on him (`025D`, `04A:00A2`, its `032B` the barrier) forwards to the
/// barrier as `0055.025` with the hit's amount, attacker and tags (rid1 →
/// rid9 → rid0, while `#6341` is unset). Once the set lets him go, the
/// same hit hurts him.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn an_invincible_body_takes_a_hit_as_the_contact_its_barrier_aura_forwards() {
    use lucy_script::{
        vm::{AuraChange, AuraSource},
        wire::Value,
    };

    const ZARYA: u32 = 0xa000_0301;
    const BARRIER: u32 = 0x8f00_0042;
    const FORWARDED: u64 = 0x0240_0000_0000_0055;
    let scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    let body = world.current_body().unwrap();
    world.change_aura(&AuraChange::Apply {
        source: Some(AuraSource {
            entity: ZARYA,
            instance: 1,
            state: 18,
            activation: 1,
        }),
        host: body,
        target: body,
        aura: 0x04a0_0000_0000_00a2,
        instigator: ZARYA,
        creator: ZARYA,
        parameters: vec![(0x0a40_0000_0000_032b, Value::Entity(BARRIER))],
    });
    world.take_messages();
    world.set_invincible(&Arc::from([body]));
    assert_eq!(
        world.damage_body(&scene, &hit(body, 50.0), FIRST_TICK, Duration::ZERO),
        None
    );
    assert_eq!(world.health_share(), Some(1.0));
    let forwarded: Vec<_> = world
        .take_messages()
        .into_iter()
        .filter(|message| message.message == FORWARDED)
        .map(|message| {
            (
                message.target,
                [0x2a, 0x12, 0x3d].map(|id| message.parameters.get(&id).cloned()),
            )
        })
        .collect();
    assert_eq!(
        forwarded,
        [(
            BARRIER,
            [
                Some(Value::Float(50.0)),
                Some(Value::Entity(0xa000_0201)),
                Some(Value::Array(Vec::new())),
            ]
        )]
    );

    world.set_invincible(&Arc::from([]));
    let damage = world
        .damage_body(&scene, &hit(body, 50.0), FIRST_TICK, Duration::ZERO)
        .unwrap();
    assert_eq!((damage.taken, damage.dealt), (50.0, 50.0));
    assert!(world.health_share().unwrap() < 1.0);

    // A kill (the environment's, the Workshop's Kill) passes Invincible.
    world.set_invincible(&Arc::from([body]));
    let kill = PlayerHit {
        kill: true,
        ..hit(body, 10_000.0)
    };
    let damage = world
        .damage_body(&scene, &kill, FIRST_TICK, Duration::ZERO)
        .unwrap();
    assert!(damage.killed);
}

#[test]
#[ignore = "requires a derived 104319 Practice Range pack"]
fn direct_force_refuses_invulnerable_dead_and_replaced_player_bodies() {
    let scene = scene();
    let card = PlayerCard::default();
    let viewer = viewer(&card);
    let mut world = spawned(&scene, &viewer);
    let body = world.current_body().unwrap();
    let by = Shooter {
        source: 0xa000_0201,
        owner: Some(0xa000_0200),
        team: 1,
        bot: false,
    };
    let push = [14.0, 2.0, 0.0];
    enter(&mut world);
    assert!(!world.knock_force(body, push, 14.0, by, Duration::ZERO));
    leave(&mut world);
    place(&mut world, &scene, outside(&scene), 0);
    assert!(!world.knock_force(body.wrapping_add(1), push, 14.0, by, Duration::ZERO));
    assert!(world.knock_force(body, push, 14.0, by, Duration::ZERO));
    world.damage_body(&scene, &hit(body, 10000.0), FIRST_TICK, Duration::ZERO);
    assert!(world.death.is_some());
    assert!(!world.knock_force(body, push, 14.0, by, Duration::ZERO));
}
