use std::{borrow::Borrow, time::Duration};

use super::*;
use crate::{
    bots::BOT_ENTITY,
    combat::Combat,
    egress::{DeliveryReport, PacketDelivery, RecordSource},
    replication::{Record, WorldDelivery},
    scene::{PlayerAppearance, PlayerCard},
    scene_assets::{PreparedScene, SceneAssets},
};
use lucy_core::tick::FIRST_TICK;
use lucy_script::bot::{DEAD_FLAG, NAMEPLATE_TEXT};
use lucy_script::expr::BodyPossession;
use lucy_script::wire::Value;
use lucy_wire::entity::{ComponentValue, EntityUpdate, Operation};

const OWNER: u32 = 0xa000_0100;

#[test]
fn a_landed_legacy_bot_rocket_keeps_its_single_explosion_release() {
    let started = 1000;
    let shot = lucy_script::vm::ShotEvent {
        entity: BOT_ENTITY,
        creator: BOT_ENTITY,
        instance: 11,
        graph: 0x0254,
        raw_state: 30,
        frame: started,
        time_ms: u64::from(started) * 16,
        activation: 2,
        activation_ms: u64::from(started) * 16,
        ordinal: 0,
        spread: None,
    };
    let mut ids = crate::projectiles::SeenIds::new();
    let entity = ids.next();
    let mut projectile = ObservedProjectile::new(
        BOT_ENTITY,
        vec![entity],
        0x0400_0000_0000_1476,
        &shot,
        0x101,
        [1.0, 2.0, 3.0],
        [0.0, 0.0, 1.0],
        started,
        started + 100,
    )
    .unwrap();
    assert!(matches!(
        projectile.open(true).as_slice(),
        [ObservedOut::Create(_)]
    ));
    projectile.creation_arrived(entity);
    assert_eq!(projectile.advance(started + 1, true, true, true).len(), 1);
    projectile.launch_arrived();
    let mut views = BotViews::default();
    views.seen.push(SeenCopy {
        serial: 1,
        rocket: 7,
        projectile,
    });
    views.finish_rocket(7, started + 3);
    // Its copy launched one tick late, so its three-tick flight ends at +4.
    let ended = started + 4;
    let out = views.seen[0].projectile.advance(ended, true, true, true);
    let [ObservedOut::Destroy(update), ObservedOut::Done] = out.as_slice() else {
        panic!("completed rocket: {out:?}");
    };
    assert_eq!(update.entity, entity);
    assert_eq!(update.operation, Some(Operation::Destroy));
    // ObservedProjectile's release frame stays 4096 ticks ahead; only the
    // native impact count distinguishes this explosion from a quiet finish.
    assert_eq!(
        update.ch2,
        Some(
            crate::projectile_wire::release(
                ended + 4096,
                1,
                crate::projectile_wire::HIDDEN_POSITION,
            )
            .unwrap()
        )
    );
}

/// Send everything the client may get now, leaving its ACK to the caller.
fn send_pending(world: &mut WorldDelivery) -> (Vec<EntityUpdate>, Vec<Arc<Record>>) {
    let ready = world.ready();
    let updates: Vec<EntityUpdate> = ready
        .iter()
        .map(|item| Borrow::<EntityUpdate>::borrow(item).clone())
        .collect();
    let records: Vec<_> = ready.iter().map(|item| item.tracked()).collect();
    let sources: Vec<_> = (0..ready.len()).map(RecordSource::Queued).collect();
    let indexes = WorldDelivery::sent_indices(&ready, &sources);
    drop(ready);
    world.sent(&indexes);
    (updates, records)
}

fn acknowledge(world: &mut WorldDelivery, records: Vec<Arc<Record>>, arrived: bool) {
    world.acknowledge(
        DeliveryReport {
            requeued_reliable: 0,
            packets: vec![PacketDelivery {
                sequence: 0,
                arrived,
                records,
            }],
        },
        Duration::ZERO,
    );
}

/// Send everything the client may get now and let all of it arrive.
fn deliver(world: &mut WorldDelivery) -> Vec<EntityUpdate> {
    let (updates, records) = send_pending(world);
    acknowledge(world, records, true);
    updates
}

fn script_chunks(updates: &[EntityUpdate]) -> Vec<u32> {
    updates
        .iter()
        .filter(|update| {
            update.chunk.is_some()
                && (crate::bots::BOT_CONTROLLER_ENTITY..0xa000_0000).contains(&update.entity)
        })
        .map(|update| update.entity)
        .collect()
}

fn practice_scene() -> PreparedScene {
    let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    // The stock bot graphs hold content the VM doesn't know yet; the Python
    // reference ran them anyway.
    assets.set_bot_unknowns(Unknowns::Tolerate);
    assets.prepare(GameMap::practice_range()).unwrap()
}

/// match.py: the bots' scripts start one per update; the world waits for
/// them. Audit native startup and timed live work with the room's ordering
/// and real collision, candidates, ruleset and observer projections. This
/// bot-runtime fixture does not route placeable or client messages.
#[test]
#[ignore = "requires the derived 104319 data with its bot graph bundle"]
fn practice_bots_start_one_script_per_update_and_the_firing_bots_shoot() {
    let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    assets.set_bot_unknowns(Unknowns::Refuse);
    let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
    let count = scene.bots().len();
    assert_eq!(count, 15, "every standard Range spawner must be audited");
    let mut combat = crate::combat::Combat::new(&scene);
    let audit = |scene: &PreparedScene, tick: u32, phase: &str| {
        let scripts = scene.bot_scripts();
        assert_eq!(
            scripts.running(),
            count - scripts.pending(),
            "a prepared bot lost its script at tick {tick}, {phase}"
        );
        for (slot, bot) in scene.bots().iter().enumerate() {
            let Some(script) = &scripts.slots[slot] else {
                continue;
            };
            let snapshot = scripts.snapshot(slot, bot.entity).unwrap();
            assert!(
                snapshot.diagnostics.is_empty(),
                "bot {:08X}, body {:016X}, tick {tick}, {phase}: {:?}",
                bot.entity,
                bot.spawn.body,
                snapshot.diagnostics
            );
            assert!(snapshot.initialization_complete());
            assert!(!snapshot.instances.is_empty());
            let latest = scripts.latest(bot.entity).unwrap();
            assert!(latest.full.instance_count() > 0);
            if script.body.frame() == tick {
                let frame = script
                    .body
                    .encoder(scripts.graphs.as_ref().unwrap(), &scripts.codecs)
                    .full(&latest.full)
                    .unwrap();
                assert!(frame.bit_len() > 0);
            }
        }
    };
    assert_eq!(scene.bot_scripts().pending(), count);
    let mut tick = FIRST_TICK;
    for prepared in 1..=count {
        assert!(!scene.bot_scripts_ready());
        scene.step_bots(tick, &[]);
        audit(&scene, tick, "construction and bot movement");
        combat.record_poses(&scene, &[], tick);
        scene.set_bot_target_candidates(&combat.target_candidates(&scene));
        audit(&scene, tick, "candidate refresh");
        // The authored firing reset waits 2.75 s; preparing 15 bots takes
        // only 15 ticks, so no firing bot can shoot during this phase.
        assert!(scene.bot_weapons(tick).is_empty());
        audit(&scene, tick, "weapons");
        scene.advance_live_bots(tick);
        audit(&scene, tick, "timed live work");
        assert!(
            scene
                .take_bot_events()
                .iter()
                .all(|event| matches!(event, BotEvent::Live { .. }))
        );
        assert_eq!(scene.bot_scripts().pending(), count - prepared);
        tick += 1;
    }
    assert!(scene.bot_scripts_ready());
    assert_eq!(scene.bot_scripts().running(), count);
    let scripts = scene.bot_scripts();
    for bot in scene.bots() {
        let latest = scripts.latest(bot.entity).unwrap();
        assert!(
            latest.plain.is_some(),
            "{:08X} has no practice nameplate",
            bot.entity
        );
    }

    let firing: BTreeSet<u32> = scene
        .bots()
        .iter()
        .filter(|bot| bot.spawn.firing)
        .map(|bot| bot.entity)
        .collect();
    assert_eq!(firing.len(), 3);
    let mut shooters = BTreeSet::new();
    let mut live = BTreeSet::new();
    for _ in 0..600 {
        scene.step_bots(tick, &[]);
        audit(&scene, tick, "bot movement");
        combat.record_poses(&scene, &[], tick);
        scene.set_bot_target_candidates(&combat.target_candidates(&scene));
        audit(&scene, tick, "candidate refresh");
        for shot in scene.bot_weapons(tick) {
            assert_eq!(shot.tick, tick);
            let BotShotKind::Projectile(projectile) = shot.kind else {
                panic!("the Practice Range bots fire projectiles");
            };
            assert_eq!(projectile.ballistics.speed, 35.0);
            assert!(
                projectile
                    .ballistics
                    .direct
                    .is_some_and(|hit| hit.amount > 0.0)
            );
            shooters.insert(shot.source);
        }
        audit(&scene, tick, "weapons");
        for event in scene.take_bot_events() {
            let BotEvent::Live { entity, .. } = event else {
                panic!("no bot died");
            };
            live.insert(entity);
        }
        scene.advance_live_bots(tick);
        audit(&scene, tick, "timed live work");
        // Keep the existing weapon-event assertion scoped to the weapon
        // phase above; non-firing bodies can publish their timed work too.
        assert!(
            scene
                .take_bot_events()
                .iter()
                .all(|event| matches!(event, BotEvent::Live { .. }))
        );
        tick += 1;
    }
    assert_eq!(shooters, firing);
    assert!(live.is_subset(&firing) && !live.is_empty());
}

/// server.py: each client gets every bot's first frame in its create's
/// datagram, right after the create (the client starts the bot's states,
/// the assembly's animation among them, when it comes), without the
/// nameplate until the mode UI has arrived, then the
/// nameplate alone, with the bot's name as its text; a surviving hit's
/// pools without a frame, its flinch's live frame; a death's frames with
/// the dead flag; and the same bot's retained script after native revival.
#[test]
#[ignore = "requires the derived 104319 data with its bot graph bundle"]
fn a_client_gets_the_bots_frames_nameplates_death_and_respawn() {
    let mut scene = practice_scene();
    let mut tick = FIRST_TICK;
    while !scene.bot_scripts_ready() {
        scene.step_bots(tick, &[]);
        tick += 1;
    }
    let mut combat = Combat::new(&scene);
    let card = PlayerCard::default();
    let viewer = PlayerAppearance {
        entity: OWNER,
        slot: 0,
        team: 0,
        spawn: 0,
        room: lucy_content::maps::SpawnChoice::First,
        card: &card,
    };
    let mut world = WorldDelivery::new(OWNER);
    world.start(&scene, &viewer, tick).unwrap();
    world.update_bots(&scene, &[], tick);
    let entities: BTreeSet<u32> = scene.bots().iter().map(|bot| bot.entity).collect();
    // Another client's initial create/frame datagram is delayed across
    // the bot's entire death and revival. Its full frame stays pending,
    // rather than being discarded for a newly allocated body.
    let mut late = WorldDelivery::new(OWNER);
    late.start(&scene, &viewer, tick).unwrap();
    late.update_bots(&scene, &[], tick);
    let (late_initial, late_records) = send_pending(&mut late);
    // Each bot's first frame goes with its create, after it.
    let first = deliver(&mut world);
    let full = script_chunks(&first);
    assert_eq!(full.iter().copied().collect::<BTreeSet<_>>(), entities);
    assert_eq!(full.len(), entities.len());
    for &entity in &entities {
        let at = |chunk: bool| {
            first
                .iter()
                .position(|update| update.entity == entity && update.chunk.is_some() == chunk)
                .unwrap()
        };
        assert!(
            at(false) < at(true),
            "{entity:08X}'s frame before its create"
        );
    }
    // Whether the client's acknowledged frame has the bot's nameplate; one
    // that has it shows the bot's hero name.
    let nameplate = |scene: &PreparedScene, world: &WorldDelivery, entity: u32| {
        let child = scene
            .bot_scripts()
            .latest(entity)
            .and_then(|latest| latest.plain.as_ref())
            .unwrap()
            .child;
        let base = &world
            .bot_stream(entity)
            .and_then(|stream| stream.base())
            .unwrap()
            .1;
        base.instance(child)?;
        let bot = scene.bots().iter().find(|bot| bot.entity == entity)?;
        assert!(!bot.spawn.name.is_empty());
        assert_eq!(
            base.instance_variable(child, NAMEPLATE_TEXT),
            Some(&Value::String(bot.spawn.name.clone())),
            "{entity:08X}'s nameplate text"
        );
        Some(())
    };
    assert!(
        entities
            .iter()
            .all(|&entity| nameplate(&scene, &world, entity).is_none())
    );

    // The mode UI arrives: each bot's nameplate follows alone.
    tick += 1;
    world
        .present(
            &scene,
            crate::mode_view::ModeFrame::Full(scene.mode_ui()),
            tick,
        )
        .unwrap();
    deliver(&mut world);
    assert!(world.mode_ready());
    world.update_bots(&scene, &[], tick);
    let nameplates = script_chunks(&deliver(&mut world));
    assert_eq!(nameplates.len(), entities.len());
    assert!(
        entities
            .iter()
            .all(|&entity| nameplate(&scene, &world, entity).is_some())
    );

    // A hit an enemy bot survives changes its pools alone: no live frame
    // (the client shows the plate itself, behavior.md "When a bot's plate
    // shows").
    let hit = scene.bots()[1..]
        .iter()
        .find(|bot| !bot.spawn.firing && bot.spawn.team != viewer.team)
        .unwrap()
        .entity;
    tick += 1;
    scene
        .bots()
        .iter()
        .find(|bot| bot.entity == hit)
        .unwrap()
        .vitals
        .lock()
        .unwrap()
        .damage(
            50.0,
            lucy_script::vitals::Death {
                time: 0.0,
                frame: tick,
                killer: OWNER | 1,
            },
        );
    scene.bot_health(hit);
    assert!(scene.take_bot_events().is_empty());

    // A death: the script's death message, then its timers. The victim, an
    // enemy bot that doesn't fire, survives a rifle hit first (its flinch's
    // live frame) and dies before the client acknowledged that frame. The
    // death's frame goes out at once all the same: with the dead flag up,
    // 0D24 hides the health bar (`#17549` reads `!#478e`).
    let slot = scene
        .bots()
        .iter()
        .position(|bot| !bot.spawn.firing && bot.spawn.team != viewer.team && bot.entity != hit)
        .unwrap();
    let victim = scene.bots()[slot].entity;
    let controller = crate::scene::bot_controller_entity(slot).unwrap();
    assert!(world.identity_ready(controller));
    tick += 1;
    scene.bots()[slot].vitals.lock().unwrap().damage(
        50.0,
        lucy_script::vitals::Death {
            time: 0.0,
            frame: tick,
            killer: OWNER | 1,
        },
    );
    scene.bot_health(victim);
    let rifle: lucy_script::weapons::DamageTags = [0x03bf, 0x09a2, 0x1e1e, 0x2d2f, 0x4d29]
        .map(|tag| 0x0d80_0000_0000_0000 | tag)
        .into_iter()
        .collect();
    scene.bot_hurt(
        victim,
        &crate::combat::BotDamage {
            source: OWNER | 1,
            dealt: 50.0,
            taken: 50.0,
            tags: rifle,
            tick,
        },
    );
    let events = scene.take_bot_events();
    assert!(matches!(
        events.as_slice(),
        [BotEvent::Live { entity, .. }] if *entity == victim
    ));
    world.update_bots(&scene, &events, tick);
    late.update_bots(&scene, &events, tick);
    tick += 1;
    scene.bots_mut()[slot].died();
    scene.bot_died(&BotDeath {
        bot: victim,
        killer: OWNER | 1,
        critical: true,
        loadout: None,
        tags: lucy_script::weapons::DamageTags::NONE,
        taken: 100.0,
        dealt: 100.0,
        tick,
    });
    let events = scene.take_bot_events();
    assert!(matches!(
        events.as_slice(),
        [BotEvent::Death { entity, frame: Some(_) }] if *entity == victim
    ));
    world.update_bots(&scene, &events, tick);
    late.update_bots(&scene, &events, tick);
    assert!(world.bot_stream(victim).unwrap().pending().next().is_some());
    assert_eq!(script_chunks(&deliver(&mut world)), [victim, victim]);
    assert!(world.bot_stream(victim).unwrap().pending().next().is_none());
    // Its acknowledged frame has the dead flag up.
    let dead = |world: &WorldDelivery| {
        world
            .bot_stream(victim)
            .and_then(|stream| stream.base())
            .unwrap()
            .1
            .entity_variable(DEAD_FLAG)
            .cloned()
    };
    assert_eq!(dead(&world), Some(Value::Bool(true)));
    // Its kill feed graph `0C18` keeps the death's crit (`0095` → #1821,
    // synced, rid10 sends it as the line's headshot marker `03EF`).
    let crit = |world: &WorldDelivery, entity: u32| {
        let base = &world
            .bot_stream(entity)
            .and_then(|stream| stream.base())
            .unwrap()
            .1;
        let feed = base
            .instance_graphs()
            .find(|&(_, graph)| graph == 0x0c18)
            .map(|(instance, _)| instance)
            .expect("the bot runs 0C18");
        base.instance_variable(feed, 1821).cloned()
    };
    assert_eq!(crit(&world, victim), Some(Value::Bool(true)));
    let death_tick = tick;
    let initial_last = late.bot_stream(victim).unwrap().pending().next().unwrap().0;
    assert!(late.bot_stream(victim).unwrap().base().is_none());
    assert!(!late.identity_ready(victim));
    let no_lifetime_change = |updates: &[EntityUpdate]| {
        assert!(updates.iter().all(|update| {
            !matches!(
                update.operation,
                Some(Operation::Create(_) | Operation::Destroy)
            ) && !(crate::bots::BOT_CONTROLLER_ENTITY..BOT_ENTITY).contains(&update.entity)
        }));
    };
    let mut updates = 0;
    let mut lost_death_records = Vec::new();
    // 0BA8's 3 s countdown starts at the end of the death frame:
    // (death * 16 + 15 + 3000) / 16 = death + 188. The old 187-frame
    // lifetime must neither halt the retained script nor cause a revival.
    for next in death_tick + 1..=death_tick + 187 {
        tick = next;
        scene.advance_bot_deaths(tick);
        assert!(
            combat
                .revive_bots(&mut scene, tick, Duration::ZERO)
                .unwrap()
                .is_empty()
        );
        let events = scene.take_bot_events();
        updates += events.len();
        assert!(events.iter().all(
            |event| matches!(event, BotEvent::DeathUpdate { entity, .. } if *entity == victim)
        ));
        world.update_bots(&scene, &events, tick);
        late.update_bots(&scene, &events, tick);
        let (sent, records) = send_pending(&mut world);
        no_lifetime_change(&sent);
        let chunks = script_chunks(&sent);
        assert!(chunks.iter().all(|&entity| entity == victim));
        if lost_death_records.is_empty() && !chunks.is_empty() {
            // Keep one corpse frame in flight through the new life.
            lost_death_records = records;
        } else {
            acknowledge(&mut world, records, true);
        }
    }
    assert!(updates > 0);
    assert!(!lost_death_records.is_empty());
    assert_eq!(dead(&world), Some(Value::Bool(true)));
    assert!(scene.bots()[slot].dead);
    let (base_last, base) = world.bot_stream(victim).unwrap().base().unwrap();
    let base = base.clone();
    let pending_death: Vec<_> = world
        .bot_stream(victim)
        .unwrap()
        .pending()
        .map(|(last, _, _)| last)
        .collect();
    assert!(!pending_death.is_empty());

    tick = death_tick + 188;
    scene.advance_bot_deaths(tick);
    let restored = combat
        .revive_bots(&mut scene, tick, Duration::ZERO)
        .unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].entity, victim);
    assert!(!scene.bots()[slot].dead);
    assert_eq!(scene.bots()[slot].entity, victim);
    assert_eq!(
        scene
            .bots()
            .iter()
            .map(|bot| bot.entity)
            .collect::<BTreeSet<_>>(),
        entities
    );
    let events = scene.take_bot_events();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event, BotEvent::Revive { entity, .. } if *entity == victim
            ))
            .count(),
        1
    );
    for peer in [&mut world, &mut late] {
        peer.queue_health(restored[0].clone());
        peer.update_bots(&scene, &events, tick);
    }
    // Native revival keeps both the acknowledged baseline and old
    // in-flight chunks; the alive update is cumulative on that baseline.
    assert_eq!(
        world.bot_stream(victim).unwrap().base(),
        Some((base_last, &base))
    );
    for last in pending_death {
        assert!(
            world
                .bot_stream(victim)
                .unwrap()
                .pending()
                .any(|(pending, _, _)| pending == last)
        );
    }
    assert_eq!(
        world
            .bot_stream(victim)
            .unwrap()
            .latest_snapshot()
            .unwrap()
            .entity_variable(DEAD_FLAG),
        Some(&Value::Bool(false))
    );
    assert!(late.bot_stream(victim).unwrap().base().is_none());
    assert_eq!(
        late.bot_stream(victim).unwrap().pending().next().unwrap().0,
        initial_last
    );
    assert!(!late.identity_ready(victim));

    // The alive script arrives while the health/filter record is lost.
    // It must not wait for the old corpse frame or reset its chunk numbers.
    let (revived, records) = send_pending(&mut world);
    no_lifetime_change(&revived);
    assert_eq!(script_chunks(&revived), [victim]);
    assert!(revived.contains(&restored[0]));
    for (update, record) in revived.iter().zip(records) {
        acknowledge(&mut world, vec![record], update != &restored[0]);
    }
    assert!(world.health_pending(victim));
    assert!(world.bot_stream(victim).unwrap().base().unwrap().0 > base_last);
    assert_eq!(dead(&world), Some(Value::Bool(false)));
    assert!(nameplate(&scene, &world, victim).is_some());
    // A loss report from the previous life cannot reinstall its death
    // state after the cumulative alive frame has been acknowledged.
    acknowledge(&mut world, lost_death_records, false);
    let retried = deliver(&mut world);
    no_lifetime_change(&retried);
    assert_eq!(retried, restored);
    assert!(!world.health_pending(victim));
    assert!(world.bot_stream(victim).unwrap().pending().next().is_none());
    assert_eq!(dead(&world), Some(Value::Bool(false)));
    assert!(world.identity_ready(victim));
    assert!(world.identity_ready(controller));

    // The delayed original create/frame ACK still establishes the same
    // stream. Its next delta must be the latest live frame, not a corpse
    // from the old life or another create/controller link.
    assert!(late_initial.iter().any(|update| {
        update.entity == victim && matches!(update.operation, Some(Operation::Create(_)))
    }));
    acknowledge(&mut late, late_records, true);
    assert!(late.identity_ready(victim));
    assert!(late.identity_ready(controller));
    assert_eq!(
        late.bot_stream(victim).unwrap().base().unwrap().0,
        initial_last
    );
    late.update_bots(&scene, &[], tick);
    let caught_up = deliver(&mut late);
    no_lifetime_change(&caught_up);
    assert_eq!(script_chunks(&caught_up), [victim]);
    assert!(caught_up.contains(&restored[0]));
    assert!(late.bot_stream(victim).unwrap().base().unwrap().0 > initial_last);
    assert_eq!(dead(&late), Some(Value::Bool(false)));
    assert!(!late.health_pending(victim));
    assert!(late.bot_stream(victim).unwrap().pending().next().is_none());

    // A firing bot dies while its rocket's copy still waits for its launch
    // (the launch needs the shot's volley in the client's acknowledged
    // frame). Its death frame goes out at once all the same, with the dead
    // flag and the held volley, and the launch follows.
    let shooter = scene
        .bots()
        .iter()
        .position(|bot| bot.spawn.firing && bot.spawn.team != viewer.team)
        .unwrap();
    let source = scene.bots()[shooter].entity;
    let mut ids = crate::projectiles::SeenIds::new();
    loop {
        tick += 1;
        scene.step_bots(tick, &[]);
        let rocket = scene
            .bot_weapons(tick)
            .iter()
            .find(|shot| shot.source == source)
            .and_then(|shot| SeenRocket::of(1, shot));
        if let Some(rocket) = &rocket {
            world.show_bot_rocket(rocket, tick, || ids.next());
        }
        let events = scene.take_bot_events();
        world.update_bots(&scene, &events, tick);
        deliver(&mut world);
        if rocket.is_some() {
            break;
        }
        assert!(tick < FIRST_TICK + 2000, "the firing bot never fired");
    }
    // The launch is the shot record in the bot body's channel 2.
    let launch = |updates: &[EntityUpdate]| {
        updates
            .iter()
            .any(|update| update.entity == source && update.ch2.is_some())
    };
    tick += 1;
    scene.bots_mut()[shooter].died();
    scene.bot_died(&BotDeath {
        bot: source,
        killer: OWNER | 1,
        critical: false,
        loadout: None,
        tags: lucy_script::weapons::DamageTags::NONE,
        taken: 200.0,
        dealt: 200.0,
        tick,
    });
    let events = scene.take_bot_events();
    world.update_bots(&scene, &events, tick);
    let died = deliver(&mut world);
    assert_eq!(script_chunks(&died), [source]);
    assert!(!launch(&died));
    let dead_flag = |world: &WorldDelivery| {
        world
            .bot_stream(source)
            .and_then(|stream| stream.base())
            .unwrap()
            .1
            .entity_variable(DEAD_FLAG)
            .cloned()
    };
    assert_eq!(dead_flag(&world), Some(Value::Bool(true)));
    // A death without a critical says so too: the client's line takes its
    // marker from the variable, not from the last line's.
    assert_eq!(crit(&world, source), Some(Value::Bool(false)));
    // The copy's launch, then the rest of the death.
    world.advance_observed(tick);
    let launched = deliver(&mut world);
    assert!(launch(&launched), "the rocket's launch after its bot died");
    for _ in 0..4 {
        tick += 1;
        world.advance_observed(tick);
        world.update_bots(&scene, &[], tick);
        deliver(&mut world);
    }
    assert_eq!(dead_flag(&world), Some(Value::Bool(true)));

    assert_eq!(scene.bots()[slot].entity, victim);
    assert!(scene.bot_scripts().latest(victim).is_some());
    assert!(world.bot_stream(victim).is_some());
    assert_eq!(dead(&world), Some(Value::Bool(false)));
    assert!(nameplate(&scene, &world, victim).is_some());

    let killed = scene.bots()[shooter].vitals.lock().unwrap().damage(
        200.0,
        lucy_script::vitals::Death {
            time: 5.0,
            frame: tick,
            killer: OWNER | 1,
        },
    );
    assert!(killed.killed);
    // While its script runs, only `0BA8` may bring the dead shooter back.
    assert!(
        combat
            .revive_bots(&mut scene, tick, Duration::from_secs(1000))
            .unwrap()
            .is_empty()
    );
    // Its script stops while it is dead. No `0BA8` counts any more, so the
    // Range's 3 s from its death at 5 s bring the same body back, with a new
    // script that goes on in the client's stream.
    scene.bot_scripts_mut().slots[shooter] = None;
    let due = Duration::from_secs(8);
    let early = due - Duration::from_millis(1);
    assert!(
        combat
            .revive_bots(&mut scene, tick, early)
            .unwrap()
            .is_empty()
    );
    let restored = combat.revive_bots(&mut scene, tick, due).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].entity, source);
    assert_eq!(scene.bots()[shooter].entity, source);
    assert!(!scene.bots()[shooter].dead);
    let vitals = Arc::clone(&scene.bots()[shooter].vitals);
    assert_eq!(vitals.lock().unwrap().total(), 200.0);
    assert!(scene.bot_scripts().latest(source).is_some());
    world.queue_health(restored[0].clone());
    let events = scene.take_bot_events();
    world.update_bots(&scene, &events, tick);
    let back = deliver(&mut world);
    no_lifetime_change(&back);
    assert_eq!(script_chunks(&back), [source]);
    // The new script never set the flag; its delta unsets the client's.
    assert_eq!(dead_flag(&world), None);
    // The timer revived it once.
    for _ in 0..2 * 188 {
        tick += 1;
        scene.step_bots(tick, &[]);
        scene.advance_bot_deaths(tick);
        assert!(
            combat
                .revive_bots(&mut scene, tick, Duration::from_secs(1000))
                .unwrap()
                .is_empty()
        );
    }
}

/// A bot's killing hit reaches its script as a player's does
/// ([`BotScripts::died`], `combat::hit_messages`): `0011.025` with the
/// kill's fields first, then `003E.025`. Only the damage message reaches
/// `0E8C` (the rifle's `09A2` flinch strength #1024, 0.2) and `0C17`'s sum
/// of the last second's damage (#337); a message after the death would
/// reach neither (a dead body takes none). The death goes out as one frame.
#[test]
#[ignore = "requires the derived 104319 data with its bot graph bundle"]
fn a_bots_killing_hit_reaches_its_script_before_its_death() {
    const FLINCH: u32 = 0x0e8c;
    const PAIN: u32 = 0x0c17;
    let mut scene = practice_scene();
    let mut tick = FIRST_TICK;
    while !scene.bot_scripts_ready() {
        scene.step_bots(tick, &[]);
        tick += 1;
    }
    scene.take_bot_events();
    let slot = scene
        .bots()
        .iter()
        .position(|bot| !bot.spawn.firing)
        .unwrap();
    let victim = scene.bots()[slot].entity;
    let rifle: lucy_script::weapons::DamageTags = [0x03bf, 0x09a2, 0x1e1e, 0x2d2f, 0x4d29]
        .map(|tag| 0x0d80_0000_0000_0000 | tag)
        .into_iter()
        .collect();
    tick += 1;
    scene.bots_mut()[slot].died();
    scene.bot_died(&BotDeath {
        bot: victim,
        killer: OWNER | 1,
        critical: false,
        loadout: None,
        tags: rifle,
        taken: 200.0,
        dealt: 200.0,
        tick,
    });
    assert!(matches!(
        scene.take_bot_events().as_slice(),
        [BotEvent::Death { entity, frame: Some(_) }] if *entity == victim
    ));
    let scripts = scene.bot_scripts();
    let body = &scripts.slots[scripts.slot(victim).unwrap()]
        .as_ref()
        .unwrap()
        .body;
    let snapshot = body.snapshot().unwrap();
    let variable = |graph: u32, id: u32| {
        snapshot
            .instances
            .values()
            .find(|instance| instance.graph == graph)
            .and_then(|instance| instance.variables.get(&id))
    };
    assert_eq!(
        variable(FLINCH, 1024),
        Some(&Value::Float(f64::from(0.2_f32)))
    );
    assert_eq!(variable(PAIN, 337), Some(&Value::Float(200.0)));
    assert_eq!(body.entity_variable(DEAD_FLAG), Some(&Value::Bool(true)));
}

/// combat.py `_bot_weapons` and `_fly`: a firing bot's rockets leave its eye
/// along its yaw and hit the enemy player standing in front of it. A rocket
/// (`0BA3` node 178) is one direct hit, no explosion: its amount is
/// `AI-possessed ? param 1961 (fallback 8) : 19`, and the bot is AI-possessed
/// with no difficulty profile, so 8 (4 m is short of its 25 m falloff).
/// Flown level from the eye it meets the player's head, but bots never
/// headshot (rule 123): 8, not 16.
#[test]
#[ignore = "requires the derived 104319 data with its bot graph bundle"]
fn a_firing_bots_rocket_hits_the_player_in_front_of_it() {
    use crate::{
        combat::{Combat, PlayerTarget, Shooter, ShotContext},
        hitscan::TargetPose,
        instance::RETAIL_QUANTA,
    };

    let mut scene = practice_scene();
    let mut tick = FIRST_TICK;
    let [x, y, z] = scene.map().spawn_point(0, 0).unwrap().0;
    let shooter = scene
        .bots_mut()
        .iter_mut()
        .find(|bot| bot.spawn.firing && bot.spawn.team != 0)
        .unwrap();
    // 4 m to the side of the player's spawn, facing it (a quarter turn: +x),
    // where the other bots leave the line clear.
    shooter.position = [x - 4.0, y, z];
    shooter.yaw = 16384.0;
    let (source, team) = (shooter.entity, shooter.spawn.team);
    while !scene.bot_scripts_ready() {
        scene.step_bots(tick, &[]);
        tick += 1;
    }
    let body = OWNER | 1;
    let player = PlayerTarget {
        published_hero: None,
        body,
        velocity: None,
        owner: OWNER,
        possession: BodyPossession::same(Some(body)),
        team: 0,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::TrainingBot, 0x80_0000, false),
        pose: TargetPose {
            feet: [x, y, z],
            height: 1.8,
            radius: 0.35,
            eye: 1.55,
            yaw: 0.0,
            shapes: None,
        },
        eye_position: None,
        dead: false,
        health: None,
        hardpoints: None,
        model_frames: None,
        tags: None,
        ai: None,
        dealt: Vec::new(),
        movement_parent: None,
    };
    let mut combat = Combat::new(&scene);
    let mut hits = Vec::new();
    for _ in 0..600 {
        scene.step_bots(tick, &[]);
        combat.record_poses(&scene, std::slice::from_ref(&player), tick);
        let context = ShotContext {
            quanta: RETAIL_QUANTA,
            tick,
            now: Duration::from_millis(u64::from(tick) * 16),
        };
        combat.step_bot_projectiles(&mut scene, context).unwrap();
        for shot in scene.bot_weapons(tick) {
            let BotShotKind::Projectile(projectile) = shot.kind else {
                panic!("the Practice Range bots fire projectiles");
            };
            if shot.source == source {
                assert_eq!(projectile.origin, [x - 4.0, y + 1.55, z]);
                assert!(projectile.direction[0] > 0.999);
            }
            let shooter = Shooter {
                source: shot.source,
                owner: scene
                    .bots()
                    .iter()
                    .position(|bot| bot.entity == shot.source)
                    .and_then(|slot| crate::scene::bot_controller_entity(slot).ok()),
                team: shot.team,
                bot: true,
            };
            combat.fire_bot_projectile(shooter, projectile, shot.tick);
        }
        hits.extend(combat.take_player_hits());
        if !hits.is_empty() {
            break;
        }
        tick += 1;
    }
    let hit = hits.first().expect("a rocket reached the player");
    assert_eq!(hit.body, body);
    assert_eq!(hit.shooter.source, source);
    assert_eq!(hit.shooter.team, team);
    assert_eq!(hits.len(), 1, "one direct hit, no splash");
    assert_eq!(hit.amount, 8.0);
    assert!(!hit.critical);
}

/// Nano Boost's aura (`053:0269`) on a Practice Range bot runs `0B9F`,
/// whose st18 (`0318` -0.5) and st19 (`0317` +0.5) the bot's world keeps:
/// a hit on it is halved, its own hits deal half again, on a bot and on a
/// player's body (`vm/statuses.rs` in `lucy_script`).
#[test]
#[ignore = "requires the derived 104319 data with its bot graph bundle"]
fn nano_boost_halves_the_damage_a_bot_takes_and_boosts_what_it_deals() {
    use crate::{
        combat::{Combat, PlayerTarget, ShotContext},
        hitscan::TargetPose,
        instance::RETAIL_QUANTA,
    };
    use lucy_script::{
        vitals::PoolKinds,
        vm::{AuraChange, HealthChange, Site},
        weapons::DamageTags,
    };

    const NANO_BOOST: u64 = 0x04a0_0000_0000_0269;
    let mut scene = practice_scene();
    let mut tick = FIRST_TICK;
    while !scene.bot_scripts_ready() {
        scene.step_bots(tick, &[]);
        tick += 1;
    }
    let team = |team| {
        scene
            .bots()
            .iter()
            .find(|bot| bot.spawn.team == team)
            .unwrap()
            .entity
    };
    let (boosted, enemy) = (team(1), team(0));
    scene.change_bot_aura(
        &AuraChange::Apply {
            source: None,
            host: boosted,
            target: boosted,
            aura: NANO_BOOST,
            instigator: boosted,
            creator: boosted,
            parameters: Vec::new(),
        },
        tick,
    );
    let body = OWNER | 1;
    let player = PlayerTarget {
        published_hero: None,
        body,
        velocity: None,
        owner: OWNER,
        possession: BodyPossession::same(Some(body)),
        team: 0,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::TrainingBot, 0x80_0000, false),
        pose: TargetPose {
            feet: [0.0; 3],
            height: 1.8,
            radius: 0.35,
            eye: 1.55,
            yaw: 0.0,
            shapes: None,
        },
        eye_position: None,
        dead: false,
        health: None,
        hardpoints: None,
        model_frames: None,
        tags: None,
        ai: None,
        dealt: Vec::new(),
        movement_parent: None,
    };
    let mut combat = Combat::new(&scene);
    combat.record_poses(&scene, std::slice::from_ref(&player), tick);
    let context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick,
        now: Duration::from_millis(u64::from(tick) * 16),
    };
    let strike = |combat: &mut Combat, scene: &mut PreparedScene, instigator, target| {
        let change = HealthChange {
            site: Site {
                entity: instigator,
                instance: 1,
                graph: 0x0043,
                node: None,
            },
            instigator,
            source: None,
            target,
            amount: 40.0,
            heal: false,
            pools: PoolKinds::ALL,
            tags: DamageTags::NONE,
            loadout: None,
            aura: None,
            knockback: None,
            frame: tick,
            kill: false,
        };
        combat
            .modify_health(scene, &change, context, |_| true)
            .and_then(|hit| hit.damage)
            .map(|damage| damage.dealt)
    };
    assert_eq!(strike(&mut combat, &mut scene, enemy, boosted), Some(20.0));
    assert_eq!(strike(&mut combat, &mut scene, boosted, enemy), Some(60.0));
    assert_eq!(strike(&mut combat, &mut scene, boosted, body), None);
    let [hit] = combat.take_player_hits().try_into().unwrap();
    assert_eq!((hit.body, hit.amount), (body, 60.0));
}

/// Exercise the actual recipient VM, script-frame export and Scene::step_bots
/// together: a native aura must stop the patrol, not only export zero mods.
#[test]
#[ignore = "requires the derived 104319 data with its bot graph bundle"]
fn sleep_aura_stops_and_releases_a_real_patrol_through_the_scene_bridge() {
    use lucy_script::vm::{AuraChange, TargetCandidate};

    const ANA: u32 = OWNER | 1;
    let mut scene = practice_scene();
    let mut tick = FIRST_TICK;
    while !scene.bot_scripts_ready() {
        scene.step_bots(tick, &[]);
        tick += 1;
    }
    let slot = scene
        .bots()
        .iter()
        .position(|bot| bot.spawn.team == 1 && !bot.spawn.route.is_empty())
        .expect("a real enemy Training Bot patrol");
    for _ in 0..400 {
        scene.step_bots(tick, &[]);
        scene.advance_live_bots(tick);
        if scene.bots()[slot].velocity[0].hypot(scene.bots()[slot].velocity[2]) > 0.5 {
            break;
        }
        tick += 1;
    }
    let bot = &scene.bots()[slot];
    assert!(bot.velocity[0].hypot(bot.velocity[2]) > 0.5);
    let target = bot.entity;
    let tags = scene
        .bot_scripts()
        .graphs
        .as_ref()
        .unwrap()
        .entity_body(bot.spawn.body)
        .unwrap()
        .target_tags
        .clone()
        .map(Arc::new);
    let candidates = [(target, 1, bot.position), (ANA, 0, [0.0; 3])].map(|(entity, team, feet)| {
        TargetCandidate {
            possession: BodyPossession::same(Some(entity)),
            velocity: None,
            entity,
            team: Some(team),
            dead: false,
            filter: crate::scene::body_filter(
                lucy_script::vm::BodyRole::TrainingBot,
                crate::scene::team_bit(team).unwrap(),
                false,
            ),
            controller: Some(entity & !0xff),
            player: Some(entity & !0xff),
            ai: false,
            ai_control: None,
            feet,
            eye_position: None,
            height: 1.8,
            radius: 0.4,
            yaw: 0.0,
            tags: (entity == target).then(|| tags.clone()).flatten(),
            health: None,
            hardpoints: None,
            spawned: Vec::new(),
            movement_parent: None,
            transform: None,
            model_frames: None,
            published_hero: None,
        }
    });
    scene.set_bot_target_candidates(&candidates);
    tick += 1;
    scene.change_bot_aura(
        &AuraChange::Apply {
            source: None,
            host: target,
            target,
            aura: 0x04a0_0000_0000_026f,
            instigator: ANA,
            creator: ANA,
            parameters: Vec::new(),
        },
        tick,
    );
    scene.advance_live_bots(tick);
    let goal = scene
        .bot_scripts()
        .move_goal(slot, target)
        .expect("the patrol's goal survives application");
    // 0BDE pos51 supplies 5 seconds to 224E. Observe its middle half,
    // well after native braking, without asserting a guessed expiry tick.
    let quarter = 5_000 / lucy_script::timeline::FRAME_MS / 4;
    for _ in 0..quarter {
        tick += 1;
        scene.step_bots(tick, &[]);
        scene.advance_live_bots(tick);
    }
    let stopped = scene.bots()[slot].position;
    assert_eq!(scene.bots()[slot].velocity, [0.0; 3]);
    for _ in 0..quarter * 2 {
        tick += 1;
        scene.step_bots(tick, &[]);
        scene.advance_live_bots(tick);
        assert_eq!(scene.bots()[slot].position, stopped);
        assert_eq!(
            scene
                .bot_scripts()
                .move_goal(slot, target)
                .map(|goal| goal.target),
            Some(goal.target)
        );
    }
    for _ in 0..quarter * 2 {
        tick += 1;
        scene.step_bots(tick, &[]);
        scene.advance_live_bots(tick);
    }
    assert_ne!(scene.bots()[slot].position, stopped);
}

/// Biotic Grenade's aura (`053:0267`) on an enemy bot plays `0C72`, whose
/// st4 grants the bot tag `02FB`: the bot's world keeps it as a player's
/// body does, and a client that has the bot gets it as the bot's component
/// 76 (added `0x2FB`, nothing suppressed). A client that starts later finds
/// it in the bot's create and gets no update for it.
#[test]
#[ignore = "requires the derived 104319 data with its bot graph bundle"]
fn a_bots_target_tags_go_out_as_its_component_76() {
    use lucy_script::vm::{AuraChange, TargetCandidate};
    use lucy_wire::entity::Component;

    const BIOTIC_GRENADE: u64 = 0x04a0_0000_0000_0267;
    const ANA: u32 = OWNER | 1;
    let mut scene = practice_scene();
    let mut tick = FIRST_TICK;
    while !scene.bot_scripts_ready() {
        scene.step_bots(tick, &[]);
        tick += 1;
    }
    let card = PlayerCard::default();
    let viewer = |entity| PlayerAppearance {
        entity,
        slot: 0,
        team: 0,
        spawn: 0,
        room: lucy_content::maps::SpawnChoice::First,
        card: &card,
    };
    let mut world = WorldDelivery::new(OWNER);
    world.start(&scene, &viewer(OWNER), tick).unwrap();
    world.update_bots(&scene, &[], tick);
    let tags_of = |update: &EntityUpdate| -> Option<Component> {
        let components = match update.operation.as_ref()? {
            Operation::Create(definition) => &definition.components,
            Operation::Update(components) => components,
            _ => return None,
        };
        components
            .iter()
            .find(|component| component.index == 76)
            .cloned()
    };
    assert!(
        deliver(&mut world)
            .iter()
            .all(|update| tags_of(update).is_none())
    );

    let bot = scene.bots().iter().find(|bot| bot.spawn.team == 1).unwrap();
    let target = bot.entity;
    let body = |entity, team, feet| TargetCandidate {
        published_hero: None,
        entity,
        velocity: None,
        possession: BodyPossession::same(Some(entity)),
        team: Some(team),
        dead: false,
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::TrainingBot,
            0x80_0000 << team,
            false,
        ),
        controller: (entity == ANA).then_some(OWNER),
        player: (entity == ANA).then_some(OWNER),
        ai: false,
        ai_control: None,
        feet,
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
        spawned: Vec::new(),
        movement_parent: None,
    };
    let candidates = [body(target, 1, bot.position), body(ANA, 0, [0.0; 3])];
    scene.set_bot_target_candidates(&candidates);
    tick += 1;
    scene.change_bot_aura(
        &AuraChange::Apply {
            source: None,
            host: target,
            target,
            aura: BIOTIC_GRENADE,
            instigator: ANA,
            creator: ANA,
            parameters: Vec::new(),
        },
        tick,
    );
    scene.advance_live_bots(tick);
    let expected = Component {
        index: 76,
        fields: vec![
            Some(ComponentValue::U32Array(vec![0x2fb])),
            Some(ComponentValue::U32Array(Vec::new())),
        ],
    };
    let events = scene.take_bot_events();
    world.update_bots(&scene, &events, tick);
    let tagged: Vec<_> = deliver(&mut world)
        .iter()
        .filter_map(|update| Some((update.entity, tags_of(update)?)))
        .collect();
    assert_eq!(tagged, [(target, expected.clone())]);
    world.update_bots(&scene, &[], tick);
    assert!(
        deliver(&mut world)
            .iter()
            .all(|update| tags_of(update).is_none())
    );

    let late = OWNER + 0x100;
    let mut world = WorldDelivery::new(late);
    world.start(&scene, &viewer(late), tick).unwrap();
    world.update_bots(&scene, &[], tick);
    let tagged: Vec<_> = deliver(&mut world)
        .iter()
        .filter_map(|update| {
            matches!(update.operation, Some(Operation::Create(_)))
                .then(|| Some((update.entity, tags_of(update)?)))
                .flatten()
        })
        .collect();
    assert_eq!(tagged, [(target, expected)]);
    world.update_bots(&scene, &[], tick);
    assert!(
        deliver(&mut world)
            .iter()
            .all(|update| tags_of(update).is_none())
    );
}

/// Moira's damaging Biotic Orb puts `02D5.053` (`002A` = 50) on an enemy
/// bot, the orb its instigator; the bot runs the aura's graph `1101`
/// (from its own bundle), whose ModifyHealth hurts it by `#499` = 50 a
/// second, dealt by Moira (`#42` = `STU_2B2E2F6D(#40, 0)`, the orb's
/// shooter, which the bot's world reads from her listed orb) with the orb
/// as its source (`m_7B93233C` = `#40`). The bot takes an aura of tick T
/// at the end of its frame T − 1 (`BotBody::change_aura`), and the rate
/// applies each frame its share of the time since (`vm/health.rs`); a bot
/// runs every frame while the rate does (`BotBody::due_by`). So by tick
/// T + 125 it has dealt 126 frames of 16 ms at 50 a second, 100.8, and
/// once the orb takes its aura off, nothing more.
#[test]
#[ignore = "requires the derived 104319 data with its bot graph bundle"]
fn the_damaging_orbs_aura_hurts_a_bot_for_its_thrower() {
    use lucy_script::{
        vm::{AuraChange, AuraSource, OwnedEntity, TargetCandidate},
        wire::Value,
    };

    const DAMAGE_ORB_AURA: u64 = 0x04a0_0000_0000_02d5;
    const MOIRA: u32 = OWNER | 1;
    const ORB: u32 = 0xa00f_0000;
    let mut scene = practice_scene();
    let mut tick = FIRST_TICK;
    while !scene.bot_scripts_ready() {
        scene.step_bots(tick, &[]);
        tick += 1;
    }
    let bot = scene.bots().iter().find(|bot| bot.spawn.team == 1).unwrap();
    let target = bot.entity;
    let body = |entity, team, feet| TargetCandidate {
        published_hero: None,
        entity,
        velocity: None,
        possession: BodyPossession::same(Some(entity)),
        team: Some(team),
        dead: false,
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::TrainingBot,
            0x80_0000 << team,
            false,
        ),
        controller: (entity == MOIRA).then_some(OWNER),
        player: (entity == MOIRA).then_some(OWNER),
        ai: false,
        ai_control: None,
        feet,
        eye_position: None,
        height: 1.8,
        radius: 0.4,
        yaw: 0.0,
        tags: None,
        health: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
        spawned: Vec::new(),
        movement_parent: None,
    };
    let mut moira = body(MOIRA, 0, [0.0; 3]);
    moira.spawned = vec![OwnedEntity {
        entity: ORB,
        projectile: true,
        position: [0.0; 3],
        health: None,
    }];
    scene.set_bot_target_candidates(&[body(target, 1, bot.position), moira]);
    let source = AuraSource {
        entity: ORB,
        instance: 1,
        state: 1,
        activation: 1,
    };
    tick += 1;
    scene.change_bot_aura(
        &AuraChange::Apply {
            source: Some(source),
            host: target,
            target,
            aura: DAMAGE_ORB_AURA,
            instigator: ORB,
            creator: ORB,
            parameters: vec![(0x0a40_0000_0000_002a, Value::Integer(50))],
        },
        tick,
    );
    assert!(scene.take_bot_health_changes().is_empty());
    let mut dealt = 0.0;
    for _ in 0..125 {
        tick += 1;
        scene.advance_live_bots(tick);
        let changes = scene.take_bot_health_changes();
        assert!(!changes.is_empty(), "a share every tick");
        for change in changes {
            assert_eq!(
                (change.target, change.instigator, change.source, change.heal),
                (target, MOIRA, Some(ORB), false),
                "{change:?}"
            );
            dealt += change.amount;
        }
    }
    assert!((dealt - 100.8_f64).abs() < 1e-9, "{dealt}");
    scene.change_bot_aura(
        &AuraChange::Remove {
            source,
            host: target,
            target,
        },
        tick,
    );
    for _ in 0..10 {
        tick += 1;
        scene.advance_live_bots(tick);
    }
    assert!(scene.take_bot_health_changes().is_empty());
}
