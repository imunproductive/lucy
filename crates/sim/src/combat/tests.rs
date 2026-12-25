use super::*;
use crate::{instance::RETAIL_QUANTA, scene_assets::SceneAssets};
use lucy_content::maps::GameMap;
use lucy_script::weapons::PhysicalImpact;

const SHOOTER: Shooter = Shooter {
    source: 0xa000_0101,
    owner: Some(0xa000_0100),
    team: 0,
    bot: false,
};

/// A created entity's graphs find its creator's body in their birth frame,
/// though the match has not recorded that body yet: the twelve
/// definitions with `25B4` (node 4 reads the hero of the owner's body),
/// turrets and the RIP-Tire among them. They started with the bodies of
/// the tick before and read none.
#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn created_entities_find_their_creators_body_at_birth() {
    use lucy_script::{
        player::EntityChange,
        vm::{EntityCreation, Site},
    };

    const CREATOR: u32 = 0xa000_0101;
    const CONTROLLER: u32 = 0xa000_0100;
    let mut assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    assets.set_player_unknowns(lucy_script::vm::Unknowns::Tolerate);
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    let mut combat = Combat::new(&scene);
    let creator = PlayerTarget {
        body: CREATOR,
        owner: CONTROLLER,
        possession: BodyPossession::same(Some(CREATOR)),
        published_hero: Some(Some(lucy_content::heroes::SOLDIER)),
        velocity: None,
        team: 0,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
        pose: TargetPose {
            feet: [1.0, 2.0, 3.0],
            height: 1.8,
            radius: 0.4,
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
    for definition in [
        0x00ae, 0x011a, 0x039c, 0x0932, 0x103a, 0x14a1, 0x174e, 0x25c3, 0x26f2, 0x272d, 0x28b7,
        0x29a9,
    ] {
        let entity = 0x8f00_0000 | definition;
        combat.change_entities(
            &scene,
            std::slice::from_ref(&creator),
            1000,
            vec![EntityChange::Create {
                entity,
                source: Site {
                    entity: CREATOR,
                    instance: 1,
                    graph: 1,
                    node: None,
                },
                creation: EntityCreation {
                    definition: 0x0400_0000_0000_0000 | u64::from(definition),
                    position: Some([1.0, 2.0, 3.0]),
                    ..EntityCreation::default()
                },
                hero: lucy_content::heroes::SOLDIER,
                team: 0,
                owner: CONTROLLER,
            }],
        );
        let actor = combat
            .spawned_mut()
            .take_actor(entity)
            .unwrap_or_else(|| panic!("{definition:04X} did not start"));
        let (component, _) = actor.into_parts();
        let snapshot = component.snapshot().unwrap();
        assert!(
            snapshot
                .instances
                .values()
                .any(|instance| instance.graph == 0x25b4),
            "{definition:04X}"
        );
        let lost: Vec<_> = snapshot
            .assumptions
            .iter()
            .filter(|item| item.class == "STU_0AC15F78")
            .collect();
        assert!(lost.is_empty(), "{definition:04X}: {lost:?}");
    }
}

#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn repeated_rifle_hits_kill_and_revive_only_the_hit_bot() {
    let runtime = lucy_testkit::runtime_dir();
    let mut assets = SceneAssets::load(runtime).unwrap();
    assets.set_bot_unknowns(lucy_script::vm::Unknowns::Tolerate);
    let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
    for tick in 1000..1000 + scene.bots().len() as u32 {
        scene.step_bots(tick, &[]);
    }
    let slot = scene
        .bots()
        .iter()
        .position(|bot| bot.spawn.team == 1)
        .unwrap();
    let bot = &scene.bots()[slot];
    let entity = bot.entity;
    let [x, y, z] = bot.position;
    let count = scene.bots().len();
    let mut combat = Combat::new(&scene);
    let mut context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick: 1100,
        now: Duration::from_secs(4),
    };
    combat.record_poses(&scene, &[], context.tick);
    let mut shot = PosedHitscan {
        actor_radii: lucy_script::weapons::ActorRadii::default(),
        map_radius: 0.0,
        shot: None,
        source: SHOOTER.source,
        // Level with the Training Bot's head: its idle pose centres the
        // head sphere 1.98 m up (from Soldier: 76's standing eye, combat.py
        // `EYE` 1.55 m, a level shot meets its chest).
        origin: [x - 8.0, y + 2.0, z],
        command: Command {
            frame: context.tick,
            yaw: 16384,
            ..Command::default()
        },
        // Along +x, as yaw 16384 aims.
        direction: [1.0, 0.0, 0.0],
        shot_frame: 1099,
        reach: 180.0,
        hit: HitDefinition {
            physical: PhysicalImpact::NONE,
            amount: 20.0,
            loadout: None,
            critical: 2.0,
            falloff: None,
            tags: [0x0d80_0000_0000_09a2].into_iter().collect(),
            allies: false,
            damage: true,
            filter: None,
            aura: None,
            knockback: None,
        },
        ray_profile: None,
        direct_volley: None,
    };
    assert!(
        combat
            .hitscan(
                &mut scene,
                shot.clone(),
                SHOOTER,
                context,
                |_| false,
                |_, _, _| false
            )
            .unwrap()
            .is_none()
    );
    assert!(
        combat
            .hitscan(
                &mut scene,
                shot.clone(),
                Shooter { team: 1, ..SHOOTER },
                context,
                |_| { true },
                |_, _, _| false
            )
            .unwrap()
            .is_none()
    );
    // A shot of a ray profile that doesn't test the bodies' hit shapes
    // passes the bot: `011D`, Soldier: 76's Biotic Field volley's, stores
    // no `m_0220680A`.
    assert!(
        combat
            .hitscan(
                &mut scene,
                PosedHitscan {
                    actor_radii: lucy_script::weapons::ActorRadii::default(),
                    map_radius: 0.0,
                    ray_profile: Some(0x0690_0000_0000_011d),
                    ..shot.clone()
                },
                SHOOTER,
                context,
                |_| true,
                |_, _, _| false
            )
            .unwrap()
            .is_none()
    );
    // While an Invincible state of the match holds the bot (Zarya's
    // Projected Barrier, from her graph), the hit is its contact alone: no
    // hit for the shooter, its pools whole.
    combat.set_invincible(&Arc::from([entity]));
    assert!(
        combat
            .hitscan(
                &mut scene,
                shot.clone(),
                SHOOTER,
                context,
                |_| true,
                |_, _, _| false
            )
            .unwrap()
            .is_none()
    );
    assert_eq!(combat.targets[slot].vitals.lock().unwrap().total(), 200.0);
    combat.set_invincible(&Arc::from([]));
    for index in 0..5 {
        let result = combat
            .hitscan(
                &mut scene,
                shot.clone(),
                SHOOTER,
                context,
                |_| true,
                |_, _, _| false,
            )
            .unwrap()
            .unwrap();
        let terminal = index == 4;
        assert_eq!(result.health.entity, entity);
        assert_eq!(
            result.notices[0],
            Some(CombatNotice::Hit {
                target: entity,
                dealt: 40.0,
                critical: true,
                killed: terminal,
                shot_frame: shot.shot_frame,
            })
        );
        assert_eq!(
            result.notices[1],
            terminal.then_some(CombatNotice::Elimination {
                killer: shot.source,
                victim: entity,
                assist: false,
            })
        );
        assert_eq!(
            combat.targets[slot].vitals.lock().unwrap().total(),
            160.0 - f64::from(index) * 40.0
        );
        assert_eq!(result.remaining, 160.0 - f64::from(index) * 40.0);
        assert_eq!(
            result.death,
            terminal.then_some(BotDeath {
                bot: entity,
                killer: SHOOTER.source,
                critical: true,
                loadout: None,
                tags: shot.hit.tags,
                taken: 40.0,
                dealt: 40.0,
                tick: context.tick,
            })
        );
        // A hit it survives carries its damage for the bot's script.
        assert_eq!(
            result.damage,
            (!terminal).then_some(BotDamage {
                source: SHOOTER.source,
                dealt: 40.0,
                taken: 40.0,
                tags: shot.hit.tags,
                tick: context.tick,
            })
        );
        assert_eq!(scene.bots()[slot].dead, terminal);
        // Its pools for every client; with the killing hit, the filter bits
        // of a dead Training Bot (`scene` module notes).
        let Some(Operation::Update(components)) = &result.health.operation else {
            panic!("the hit's health update");
        };
        let indices: Vec<u8> = components.iter().map(|component| component.index).collect();
        assert_eq!(indices, if terminal { vec![51, 26] } else { vec![51] });
        if terminal {
            assert_eq!(
                components[1],
                crate::scene::filter_component(
                    0x0100_0000 | crate::scene::BODY_KINDS | 0x4000 | crate::scene::DEAD
                )
            );
            scene.bot_died(result.death.as_ref().unwrap());
        }
    }
    assert!(
        combat
            .hitscan(
                &mut scene,
                shot.clone(),
                SHOOTER,
                context,
                |_| true,
                |_, _, _| false
            )
            .unwrap()
            .is_none()
    );
    // The shooter's board, as the match counts it from the room's native
    // stats: ten shots, four missed (the bot not yet seen, a shooter of
    // its team, the shot that passed it, the dead bot), six critical hits
    // (the one that met it Invincible dealt nothing; the five others took
    // its 200), and the kill: an elimination and a final blow.
    let catalog = scene.stats();
    let board = *scene.board_stats();
    let mut stats = PlayerStats::default();
    for tracked in combat.take_tracked_stats() {
        assert_eq!(tracked.targets, [SHOOTER.owner.unwrap()]);
        for stat in tracked.stats {
            catalog.credit(&mut stats, stat, tracked.amount);
        }
    }
    let value = |stat| catalog.value(&stats, stat);
    assert_eq!(value(board.eliminations), 1.0);
    assert_eq!(value(FINAL_BLOWS), 1.0);
    assert_eq!(value(board.hero_damage), 200.0);
    assert_eq!(value(SHOTS_FIRED), 10.0);
    // Weapon Accuracy (`002F`) and Critical Hit Accuracy (`03E2`), derived
    // by the data's rules.
    assert_eq!(value(0x0860_0000_0000_002f), 6.0 / 10.0);
    assert_eq!(value(0x0860_0000_0000_03e2), 1.0);
    assert!(combat.take_tracked_stats().is_empty());
    // `0BA8`'s authored wait is 3 s: ceil(3 / 0.016) = 188
    // ticks after this death. The graph alone asks for it: the match's
    // clock is far past the timer for bots without `0BA8` all along.
    let late = context.now + scene.respawn_time() * 100;
    for tick in context.tick + 1..1288 {
        scene.advance_bot_deaths(tick);
        assert!(
            combat
                .revive_bots(&mut scene, tick, late)
                .unwrap()
                .is_empty()
        );
    }
    scene.advance_bot_deaths(1288);
    let [revived] = combat
        .revive_bots(&mut scene, 1288, late)
        .unwrap()
        .try_into()
        .ok()
        .unwrap();
    assert_eq!(revived.entity, entity);
    let Some(Operation::Update(components)) = revived.operation else {
        panic!("same-body health and filter update");
    };
    assert_eq!(
        components
            .iter()
            .map(|component| component.index)
            .collect::<Vec<_>>(),
        [51, 26]
    );
    assert_eq!(
        components[1],
        crate::scene::bot_filter(&scene.bots()[slot]).unwrap()
    );
    assert_eq!(scene.bots().len(), count);
    assert!(!scene.bots()[slot].dead);
    assert_eq!(combat.targets[slot].vitals.lock().unwrap().total(), 200.0);
    context.now += lucy_core::tick::TICK_PERIOD * (1288 - context.tick);
    context.tick = 1288;
    combat.record_poses(&scene, &[], context.tick);
    assert!(
        combat
            .hitscan(
                &mut scene,
                shot.clone(),
                SHOOTER,
                context,
                |_| true,
                |_, _, _| false
            )
            .unwrap()
            .is_none()
    );
    shot.command.frame = context.tick;
    assert!(
        combat
            .hitscan(
                &mut scene,
                shot.clone(),
                SHOOTER,
                context,
                |visible| visible == entity,
                |_, _, _| false
            )
            .unwrap()
            .is_some()
    );
    assert_eq!(combat.targets[slot].vitals.lock().unwrap().total(), 160.0);
    // One death, one revival: nothing brings the living bot back again.
    for tick in 1289..=1288 + 2 * 188 {
        scene.step_bots(tick, &[]);
        scene.advance_bot_deaths(tick);
        assert!(
            combat
                .revive_bots(&mut scene, tick, late)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn native_bot_graph_pool_changes_share_authority_and_replicate_once() {
    let runtime = lucy_testkit::runtime_dir();
    let mut assets = SceneAssets::load(runtime).unwrap();
    assets.set_bot_unknowns(lucy_script::vm::Unknowns::Tolerate);
    let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
    for tick in 1..=scene.bots().len() as u32 + 1 {
        scene.step_bots(tick, &[]);
    }
    assert!(scene.bot_scripts_ready());
    assert_eq!(scene.bot_scripts().entities().len(), scene.bots().len());
    for bot in scene.bots() {
        let vitals = bot.vitals.lock().unwrap();
        assert_eq!(
            vitals.amount(None, true),
            bot.spawn.health,
            "{}",
            bot.spawn.name
        );
        assert_eq!(vitals.total(), bot.spawn.health, "{}", bot.spawn.name);
    }
    let mut combat = Combat::new(&scene);
    // Initial graph registration was already delivered with body startup.
    let _ = combat.take_bot_pool_changes(&scene);
    let bot = &scene.bots()[0];
    assert!(Arc::ptr_eq(&bot.vitals, &combat.targets[0].vitals));
    let pool = bot
        .vitals
        .lock()
        .unwrap()
        .add_temporary_pool(lucy_script::vitals::PoolKind::Shields, 750.0, 750.0, None)
        .unwrap();
    let changes = combat.take_bot_pool_changes(&scene);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].remaining, bot.spawn.health + 750.0);
    assert!(changes[0].notices.iter().all(Option::is_none));
    assert!(changes[0].damage.is_none());
    assert_eq!(changes[0].healed, 0.0);
    assert!(combat.take_bot_pool_changes(&scene).is_empty());
    bot.vitals.lock().unwrap().drain_pool(pool, 125.0);
    let changes = combat.take_bot_pool_changes(&scene);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].remaining, bot.spawn.health + 625.0);
    assert!(combat.take_bot_pool_changes(&scene).is_empty());
}

#[test]
fn heroes_respawn_after_the_mode_time() {
    let times = RespawnTimes::from_json(r#"{"0x0230000000000018": 3}"#).unwrap();
    assert_eq!(
        times.for_mode(0x0230_0000_0000_0018),
        Duration::from_secs(3)
    );
    assert_eq!(
        times.for_mode(0x0230_0000_0000_0001),
        Duration::from_secs(10)
    );
    assert_eq!(RESPAWN_RETRY, Duration::from_millis(250));
}

/// The kill feed line reads the killer, the credited body (00BD), the
/// tags (003D), the crit, the loadout and the assisters' bodies (03E7)
/// from the "died" message; a player's body's death layer `01CB` its
/// killer's controller (07A9) and the set camera's fields (0232-0234).
#[test]
fn the_died_message_names_the_killer_the_crit_the_loadout_and_the_tags() {
    let melee: DamageTags = [0x0d80_0000_0000_0302].into_iter().collect();
    let camera = DeathCamera {
        killer_controller: 0xa000_0200,
        position: [1.0, 2.0, 3.0],
    };
    let (message, parameters) = death_message(
        0xa000_0201,
        true,
        Some(0x0b90_0000_0000_008d),
        melee,
        &[0xa001_0201],
        Some(camera),
    );
    assert_eq!(message, DIED);
    assert_eq!(parameters[&KILLER], Value::Entity(0xa000_0201));
    assert_eq!(parameters[&CREDITED], Value::Entity(0xa000_0201));
    assert_eq!(
        parameters[&DAMAGE_TAGS],
        Value::Array(vec![Value::Asset(0x0d80_0000_0000_0302)])
    );
    assert_eq!(parameters[&CRIT], Value::Bool(true));
    assert_eq!(parameters[&LOADOUT], Value::Asset(0x0b90_0000_0000_008d));
    assert_eq!(
        parameters[&ASSISTS],
        Value::Array(vec![Value::Entity(0xa001_0201)])
    );
    assert_eq!(parameters[&KILLER_CONTROLLER], Value::Entity(0xa000_0200));
    assert_eq!(parameters[&SET_CAMERA], Value::Bool(false));
    assert_eq!(
        parameters[&SET_CAMERA_POINT],
        Value::Vector([1.0, 2.0, 3.0])
    );
    assert_eq!(parameters[&SET_CAMERA_ON_BODY], Value::Bool(false));
    let plain = death_message(1, false, None, DamageTags::NONE, &[], None).1;
    assert_eq!(plain[&LOADOUT], Value::Null);
    assert_eq!(plain[&DAMAGE_TAGS], Value::Array(Vec::new()));
    assert_eq!(plain[&ASSISTS], Value::Array(Vec::new()));
    assert!(!plain.contains_key(&KILLER_CONTROLLER) && !plain.contains_key(&SET_CAMERA));
}

/// A hit the body survives: its damage message carries the hit's tags, the
/// attacker, the damage dealt and the unit direction from the attacker to
/// the body; none (null) when the two meet.
#[test]
fn the_damage_message_carries_the_tags_the_attacker_and_the_way() {
    let splash: DamageTags = [0x0d80_0000_0000_078d].into_iter().collect();
    let direction = damage_direction([1.0, 0.0, 1.0], [1.0, 0.0, 5.0]);
    assert_eq!(direction, Some([0.0, 0.0, 1.0]));
    let (message, parameters) = damage_message(0x8000_8800, 37.5, splash, direction);
    assert_eq!(message, DAMAGED);
    assert_eq!(parameters[&DAMAGE_TAGS], splash.to_value());
    assert_eq!(parameters[&DAMAGE_SOURCE], Value::Entity(0x8000_8800));
    assert_eq!(parameters[&DAMAGE_AMOUNT], Value::Float(37.5));
    assert_eq!(
        parameters[&DAMAGE_DIRECTION],
        Value::Vector([0.0, 0.0, 1.0])
    );
    assert_eq!(damage_direction([2.0; 3], [2.0; 3]), None);
    assert_eq!(
        damage_message(1, 1.0, DamageTags::NONE, None).1[&DAMAGE_DIRECTION],
        Value::Null
    );
}

/// The messages a hit gives the body, in order: a hit it survives, its
/// damage message (the damage dealt) and its contact message (`00C8.025`,
/// the damage the hit brought); a killing hit, its damage message with the
/// kill's fields (`1544` rid54 reads the credited body, crit, loadout and
/// assists from `0011.025`), its contact message, then the death message,
/// which alone carries the death layer's camera fields.
#[test]
fn a_killing_hit_sends_its_damage_message_before_the_death_message() {
    let splash: DamageTags = [0x0d80_0000_0000_078d].into_iter().collect();
    let loadout = Some(0x0b90_0000_0000_008e);
    let hit = PlayerHit {
        body: 0xa000_0201,
        shooter: SHOOTER,
        amount: 120.0,
        critical: true,
        loadout,
        frame: 1000,
        world_tick: Some(1000),
        heal: false,
        pools: PoolKinds::ALL,
        tags: splash,
        direction: Some([0.0, 0.0, 1.0]),
        environment: false,
        from: None,
        source: None,
        health_pack: false,
        kill: false,
    };
    let camera = Some(DeathCamera {
        killer_controller: 0xa000_0100,
        position: [0.0; 3],
    });
    let damage = damage_message(SHOOTER.source, 75.0, splash, hit.direction);
    let contact = (
        CONTACT,
        damage_message(SHOOTER.source, 120.0, splash, hit.direction).1,
    );
    assert_eq!(
        hit_messages(&hit, hit.tags, (120.0, 75.0), None, camera),
        [damage.clone(), contact.clone()]
    );

    let [(first, killing), second, died] =
        hit_messages(&hit, hit.tags, (120.0, 75.0), Some(&[]), camera)
            .try_into()
            .unwrap();
    assert_eq!(first, DAMAGED);
    assert_eq!(second, contact);
    for (field, value) in &damage.1 {
        assert_eq!(&killing[field], value);
    }
    assert_eq!(killing[&CREDITED], Value::Entity(SHOOTER.source));
    assert_eq!(killing[&CRIT], Value::Bool(true));
    assert_eq!(killing[&LOADOUT], Value::Asset(0x0b90_0000_0000_008e));
    assert_eq!(killing[&ASSISTS], Value::Array(Vec::new()));
    assert!(!killing.contains_key(&KILLER_CONTROLLER));
    assert_eq!(
        died,
        death_message(SHOOTER.source, true, loadout, splash, &[], camera)
    );
}

/// A kill's credit (`kill_credit`): slot 0 kills slot 1. Damage within
/// 3 s of the death credits an elimination (slot 2, who hit 3 s before);
/// damage 1 ms longer ago doesn't (slot 3). An offensive assist state on
/// the victim credits its assister (slot 4, Discord); a defensive one on
/// an eliminator credits its own (slot 5 healed slot 2); one on someone
/// else (slot 3) credits nothing, nor one whose assister is the killer;
/// with both kinds, the defensive one stands (slot 4 also heals the
/// killer).
#[test]
fn a_kill_credits_recent_damagers_and_the_assist_states_assisters() {
    const OWNERS: [u32; 7] = [101, 203, 307, 409, 503, 607, 709];
    const BODIES: [u32; 7] = [
        0x9010_3027,
        0x9071_2546,
        0x9028_6501,
        0x9049_1375,
        0x9062_8573,
        0x9036_4912,
        0x9057_1248,
    ];
    let body = |slot: u32| BODIES[slot as usize];
    let owner = |slot: u32| OWNERS[slot as usize];
    let mut stats = [(); 7].map(|_| PlayerStats::default());
    // No source body remains in a world; only immutable participant IDs
    // in the damage ledger and assist entries can resolve these players.
    let players: Vec<_> = OWNERS
        .iter()
        .zip(&mut stats)
        .map(|(&entity, stats)| CombatPlayer {
            entity,
            world: None,
            stats,
        })
        .collect();
    let player_of = |entity| super::player_of(&players, entity);
    assert_eq!(player_of(body(2)), None);
    assert_eq!(player_of(owner(2)), Some(2));
    let death = Duration::from_secs(20);
    assert!(credits_damage(death - DAMAGE_CREDIT, death));
    assert!(!credits_damage(
        death - DAMAGE_CREDIT - Duration::from_millis(1),
        death
    ));
    let link = |assister: u32, target: u32, kind| AssistLink {
        assisters: vec![owner(assister)],
        targets: vec![body(target)],
        kind,
        linger_ms: 0,
    };
    let links = [
        link(4, 1, ASSIST_OFFENSIVE),
        link(5, 2, ASSIST_DEFENSIVE),
        link(6, 3, ASSIST_DEFENSIVE),
        link(0, 1, ASSIST_OFFENSIVE),
        link(4, 0, ASSIST_DEFENSIVE),
    ];
    let bodies: Vec<_> = (0..7).map(|slot| Some(body(slot))).collect();
    // The victim's attackers in the window: the killer and slot 2.
    let credit = kill_credit(
        (1, body(1)),
        Some(0),
        &[owner(2), owner(0)],
        &links,
        &bodies,
        player_of,
    );
    assert_eq!(
        credit,
        KillCredit {
            eliminations: vec![2],
            assists: vec![(4, Assist::Defensive), (5, Assist::Defensive)],
        }
    );
}

/// An environment kill credits the last enemy knock of the body for 10 s
/// (`KNOCKBACK_CREDIT`, KarQ's measure) and no other body's; a later knock
/// takes it over; the body's own explosion, a jump, or a landing it lives
/// through (forgotten once the tick's environment kills are dealt) cancels
/// it, while the landing that kills (the catch floor) still credits it. A
/// graph's Set Environment Credit Player names it as a knock would.
#[test]
fn an_environment_kill_credits_the_last_knock_until_a_jump_or_a_landing() {
    const BODY: u32 = 0xa000_0201;
    let other = Shooter {
        source: 0xa000_0301,
        owner: Some(0xa000_0300),
        ..SHOOTER
    };
    let at = Duration::from_secs(20);
    let mut credit = KnockCredit::default();
    assert_eq!(credit.credit(BODY, at), None, "no knock");
    credit.knocked(BODY, SHOOTER, at);
    assert_eq!(credit.credit(BODY, at + KNOCKBACK_CREDIT), Some(SHOOTER));
    let late = at + KNOCKBACK_CREDIT + Duration::from_millis(1);
    assert_eq!(credit.credit(BODY, late), None, "past 10 s");
    assert_eq!(credit.credit(BODY | 0x02, at), None, "another body");
    credit.posed(false, false);
    credit.settle();
    assert_eq!(credit.credit(BODY, at), Some(SHOOTER), "still in the air");
    credit.knocked(BODY, other, at);
    assert_eq!(credit.credit(BODY, at), Some(other), "the last knock");

    credit.posed(true, false);
    assert_eq!(
        credit.credit(BODY, at),
        Some(other),
        "the landing that kills"
    );
    credit.settle();
    assert_eq!(credit.credit(BODY, at), None, "a landing he lived through");

    credit.knocked(BODY, SHOOTER, at);
    credit.posed(false, true);
    assert_eq!(credit.credit(BODY, at), None, "a jump");
    credit.knocked(BODY, SHOOTER, at);
    credit.own_push();
    assert_eq!(credit.credit(BODY, at), None, "his own explosion");

    // A graph names the credit (`STU_545AB3B8`): as a knock, or nobody.
    credit.named(BODY, Some(other), at);
    assert_eq!(credit.credit(BODY, at), Some(other), "a named credit");
    credit.named(BODY, None, at);
    assert_eq!(credit.credit(BODY, at), None, "named nobody");
}

#[test]
fn shooters_hit_other_teams_and_everyone_in_a_free_for_all() {
    let target = |body, team, dead, hurt| PlayerSlot {
        target: PlayerTarget {
            published_hero: None,
            body,
            velocity: None,
            owner: body & !0xff,
            possession: BodyPossession::same(Some(body)),
            team,
            filter: crate::scene::body_filter(
                lucy_script::vm::BodyRole::Hero,
                0x80_0000 << team,
                dead,
            ),
            pose: TargetPose {
                feet: [0.0; 3],
                height: 1.8,
                radius: 0.4,
                eye: 1.55,
                yaw: 0.0,
                shapes: None,
            },
            eye_position: None,
            dead,
            health: Some({
                let mut vitals = Vitals::empty();
                vitals
                    .add_pool(
                        lucy_script::vitals::PoolKind::Health,
                        200.0,
                        if hurt { 100.0 } else { 200.0 },
                    )
                    .unwrap();
                vitals.health_snapshot()
            }),
            hardpoints: None,
            model_frames: None,
            tags: None,
            ai: None,
            dealt: Vec::new(),
            movement_parent: None,
        },
        history: TargetHistory::new(None),
    };
    let combat = Combat {
        targets: Vec::new(),
        players: vec![
            target(0xa000_0101, 0, false, true),
            target(0xa000_0201, 0, false, false),
            target(0xa000_0301, 1, false, false),
            target(0xa000_0401, 1, true, true),
            target(0xa000_0501, 0, false, true),
            target(0xa000_0601, 0, true, true),
        ],
        rockets: Vec::new(),
        player_hits: Vec::new(),
        player_pushes: Vec::new(),
        seen_ids: SeenIds::new(),
        field_ids: FieldIds::default(),
        spawned: SpawnedEntities::new(
            Arc::new(
                lucy_script::graph::GraphStore::from_json(
                    br#"{"version": 1, "graphs": [], "bodies": {}, "missing": []}"#,
                )
                .unwrap(),
            ),
            Arc::default(),
            0,
            0,
            0.0,
            None,
        ),
        next_rocket: 0,
        landed: Vec::new(),
        projectile_events: Vec::new(),
        auras: Vec::new(),
        counted: Vec::new(),
        modified: Vec::new(),
        invincible: Arc::new([]),
    };
    let bodies = |free_for_all, allies, hurt_only| -> Vec<u32> {
        combat
            .player_candidates(SHOOTER, free_for_all, |slot| Some(slot.target.pose.clone()))
            .filter(|candidate| {
                let target = &combat
                    .players
                    .iter()
                    .find(|slot| slot.target.body == candidate.entity)
                    .unwrap()
                    .target;
                let hit = HitDefinition {
                    physical: PhysicalImpact::NONE,
                    knockback: None,
                    amount: 1.0,
                    loadout: None,
                    critical: 1.0,
                    falloff: None,
                    tags: DamageTags::NONE,
                    allies,
                    damage: true,
                    filter: None,
                    aura: None,
                };
                hit.admits_relation(candidate.relation == TargetRelation::Enemy)
                    && (candidate.relation == TargetRelation::Enemy || !hurt_only || target.hurt())
            })
            .map(|target| target.entity)
            .collect()
    };
    assert_eq!(bodies(false, false, false), [0xa000_0301]);
    assert_eq!(
        bodies(true, false, false),
        [0xa000_0201, 0xa000_0301, 0xa000_0501]
    );
    assert_eq!(bodies(false, true, true), [0xa000_0301, 0xa000_0501]);
    assert_eq!(
        bodies(false, true, false),
        [0xa000_0201, 0xa000_0301, 0xa000_0501]
    );
    assert_eq!(
        bodies(true, true, true),
        [0xa000_0201, 0xa000_0301, 0xa000_0501]
    );
    assert_eq!(
        bodies(true, true, false),
        [0xa000_0201, 0xa000_0301, 0xa000_0501]
    );
}

/// The bodies the statescript's target searches find (`TrackTargets`):
/// the players' bodies as recorded this tick, then every bot, with their
/// teams, capsules and deaths.
#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn target_searches_see_the_players_then_the_bots() {
    const CURRENT: u32 = 0x9012_3456;
    const PRIMARY: u32 = 0x9076_5432;
    let possession = BodyPossession::new(Some(CURRENT), Some(PRIMARY));
    let scene = SceneAssets::load(lucy_testkit::runtime_dir())
        .unwrap()
        .prepare(GameMap::practice_range())
        .unwrap();
    let mut combat = Combat::new(&scene);
    let pose = TargetPose {
        feet: [1.0, 2.0, 3.0],
        height: 1.8,
        radius: 0.4,
        eye: 1.55,
        yaw: 0.0,
        shapes: None,
    };
    let player = PlayerTarget {
        body: CURRENT,
        owner: SHOOTER.owner.unwrap(),
        possession,
        published_hero: Some(Some(lucy_content::heroes::SOLDIER)),
        velocity: None,
        team: 1,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x100_0000, true),
        pose: pose.clone(),
        eye_position: Some([1.0, 3.125, 3.0]),
        dead: true,
        health: None,
        hardpoints: None,
        model_frames: None,
        tags: None,
        ai: None,
        dealt: Vec::new(),
        movement_parent: Some(0x8000_0123),
    };
    combat.record_poses(&scene, std::slice::from_ref(&player), 1000);
    let candidates = combat.target_candidates(&scene);
    assert_eq!(candidates.len(), 1 + scene.bots().len());
    assert_eq!(
        candidates[0],
        TargetCandidate {
            entity: CURRENT,
            possession,
            published_hero: Some(Some(lucy_content::heroes::SOLDIER)),
            velocity: None,
            team: Some(1),
            dead: true,
            filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x100_0000, true),
            controller: SHOOTER.owner,
            player: SHOOTER.owner,
            ai: false,
            ai_control: None,
            feet: pose.feet,
            eye_position: Some([1.0, 3.125, 3.0]),
            height: pose.height,
            radius: pose.radius,
            yaw: pose.yaw,
            tags: None,
            health: None,
            hardpoints: None,
            transform: Some(lucy_script::expr::EntityTransform {
                translation: [1.0, 2.0, 3.0],
                ..lucy_script::expr::EntityTransform::IDENTITY
            }),
            model_frames: None,
            spawned: Vec::new(),
            movement_parent: Some(0x8000_0123),
        }
    );
    for (slot, (candidate, bot)) in candidates[1..].iter().zip(scene.bots()).enumerate() {
        let target = scene.bot_target(bot);
        assert_eq!(candidate.published_hero, None);
        assert_eq!(
            (candidate.entity, candidate.team, candidate.dead),
            (bot.entity, Some(bot.spawn.team), bot.dead)
        );
        assert_eq!(
            (candidate.controller, candidate.ai),
            (
                Some(crate::scene::bot_controller_entity(slot).unwrap()),
                true
            )
        );
        assert_eq!(
            (candidate.feet, candidate.height, candidate.radius),
            (target.feet, target.height, target.radius)
        );
        let [x, y, z] = bot.position;
        assert_eq!(
            candidate.eye_position,
            scene
                .body_eyes(bot.spawn.body)
                .map(|eyes| [x, y + eyes.standing, z])
        );
    }
    assert_eq!(
        candidates[1].possession,
        BodyPossession::same(Some(scene.bots()[0].entity))
    );
    let mut retained = player.clone();
    retained.body = PRIMARY;
    combat.record_poses(&scene, &[retained.clone(), player], 1001);
    let owner = SHOOTER.owner.unwrap();
    let shooter = combat.shooter(&scene, owner).unwrap();
    assert_eq!(
        shooter.source, CURRENT,
        "controller selects current, not first body"
    );
    assert_eq!(shooter.owner, Some(owner));
    assert_eq!(combat.shooter(&scene, PRIMARY).unwrap().source, PRIMARY);
    combat.record_poses(&scene, &[retained], 1002);
    assert_eq!(combat.shooter(&scene, owner), None, "no current body");
    assert_eq!(combat.shooter(&scene, PRIMARY).unwrap().source, PRIMARY);

    // The launch's attribution survives both bodies retiring. The native
    // source remains the dealer, while the participant receives the stats.
    combat.record_poses(&scene, &[], 1003);
    let bot = scene
        .bots()
        .iter()
        .find(|bot| bot.spawn.team != shooter.team)
        .unwrap();
    let impact = Impact {
        entity: bot.entity,
        distance: 0.0,
        damage: 1.0,
        critical: false,
        loadout: None,
        tags: DamageTags::NONE,
        heal: 0.0,
        pools: PoolKinds::ALL,
        knockback: None,
    };
    let context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick: 1003,
        now: Duration::from_secs(4),
    };
    let mut scene = scene;
    let hit = combat
        .apply_bot_impact(
            &mut scene,
            shooter,
            context.tick,
            None,
            context,
            &impact,
            None,
        )
        .unwrap();
    assert_eq!(hit.dealer, CURRENT);
    assert_eq!(hit.damage.unwrap().source, CURRENT);
    let stats = combat.take_tracked_stats();
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].targets, [owner]);
    assert_eq!(stats[0].stats, [scene.board_stats().hero_damage]);
    assert_eq!(stats[0].amount, 1.0);

    let bot_slot = scene
        .bots()
        .iter()
        .position(|bot| bot.entity == impact.entity)
        .unwrap();
    let bot_shooter = combat.shooter(&scene, impact.entity).unwrap();
    assert_eq!(
        bot_shooter.owner,
        Some(crate::scene::bot_controller_entity(bot_slot).unwrap())
    );
    combat.count_shot(bot_shooter, Some(false));
    assert!(
        combat.take_tracked_stats().is_empty(),
        "a bot controller earns no participant stats"
    );
}

/// A player's shot on another player's body: the hit waits for the match
/// with what the victim's damage message carries (`damage_message`): the
/// shooter's body as the attacker, the weapon's damage tags and the way
/// from the shooter's feet to the victim's, as this tick placed them.
#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn a_players_shot_on_another_player_carries_its_tags_and_way() {
    const ENEMY: u32 = 0xa000_0201;
    let mut scene = SceneAssets::load(lucy_testkit::runtime_dir())
        .unwrap()
        .prepare(GameMap::practice_range())
        .unwrap();
    // Open ground beside a bot, which stands behind the enemy.
    let [x, y, z] = scene.bots()[0].position;
    let mut combat = Combat::new(&scene);
    let context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick: 1000,
        now: Duration::from_secs(4),
    };
    let player = |body, team, feet| PlayerTarget {
        published_hero: None,
        body,
        velocity: None,
        owner: body & !0xff,
        possession: BodyPossession::same(Some(body)),
        team,
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            0x80_0000 << team,
            false,
        ),
        pose: TargetPose {
            feet,
            height: 1.8,
            radius: 0.4,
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
    combat.record_poses(
        &scene,
        &[
            player(SHOOTER.source, 0, [x - 8.0, y, z]),
            player(ENEMY, 1, [x - 4.0, y, z]),
        ],
        context.tick,
    );
    let tags: DamageTags = [0x0d80_0000_0000_03bf, 0x0d80_0000_0000_09a2]
        .into_iter()
        .collect();
    let shot = PosedHitscan {
        actor_radii: lucy_script::weapons::ActorRadii::default(),
        map_radius: 0.0,
        shot: None,
        source: SHOOTER.source,
        origin: [x - 8.0, y + 1.2, z],
        command: Command {
            frame: context.tick,
            yaw: 16384,
            ..Command::default()
        },
        direction: [1.0, 0.0, 0.0],
        shot_frame: 999,
        reach: 100.0,
        hit: HitDefinition {
            physical: PhysicalImpact::NONE,
            amount: 19.0,
            loadout: None,
            critical: 2.0,
            falloff: None,
            tags,
            allies: false,
            damage: true,
            filter: None,
            aura: None,
            knockback: None,
        },
        ray_profile: None,
        direct_volley: None,
    };
    assert!(
        combat
            .hitscan(
                &mut scene,
                shot.clone(),
                SHOOTER,
                context,
                |_| true,
                |_, _, _| false
            )
            .unwrap()
            .is_none(),
        "the enemy player stands in front of the bot"
    );
    let [hit] = combat.take_player_hits().try_into().unwrap();
    assert_eq!(
        (hit.body, hit.shooter, hit.amount, hit.heal, hit.critical),
        (ENEMY, SHOOTER, 19.0, false, false)
    );
    assert_eq!(hit.tags, tags);
    assert_eq!(hit.direction, Some([1.0, 0.0, 0.0]));
}

/// The Biotic Rifle's hit (`0B94` st44: 70, strikes hurt allies) on the
/// Practice Range, after leafall903/ORPHEUS (MIT) `test_game_ana.py`
/// (c239a84): a hurt Friendly Bot heals 70 and then the rest to full, with
/// no notice; at full health the shot passes through it to the Training
/// Bot behind, which takes 70 with the shooter's 25001; a hurt allied
/// player's body is healed by the match, an unhurt one is passed through;
/// the hip dart, a projectile, heals the same.
#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn the_biotic_rifle_heals_hurt_allies_and_damages_enemies() {
    use crate::projectile_flight::ProjectileFlight;

    const RIFLE: HitDefinition = HitDefinition {
        physical: PhysicalImpact::NONE,
        amount: 70.0,
        loadout: Some(0x0b90_0000_0000_00e3),
        critical: 1.0,
        falloff: None,
        allies: true,
        damage: true,
        filter: Some(HitFilterPath::Direct),
        aura: None,
        tags: DamageTags::NONE,
        knockback: None,
    };
    let mut scene = SceneAssets::load(lucy_testkit::runtime_dir())
        .unwrap()
        .prepare(GameMap::practice_range())
        .unwrap();
    let team = |team| {
        scene
            .bots()
            .iter()
            .position(|bot| bot.spawn.team == team)
            .unwrap()
    };
    let (friendly, enemy) = (team(0), team(1));
    let [x, y, z] = scene.bots()[friendly].position;
    scene.bots_mut()[enemy].position = [x + 2.0, y, z];
    let (friendly_bot, enemy_bot) = (scene.bots()[friendly].entity, scene.bots()[enemy].entity);
    let full = scene.bots()[friendly].spawn.health;
    let mut combat = Combat::new(&scene);
    let context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick: 1000,
        now: Duration::from_secs(4),
    };
    combat.record_poses(&scene, &[], context.tick);
    let shot = PosedHitscan {
        actor_radii: ActorRadii {
            enemy: 0.0,
            ally: f64::from(0.3_f32),
        },
        map_radius: 0.0,
        shot: Some(rifle_source()),
        source: SHOOTER.source,
        origin: [x - 8.0, y + 1.2, z],
        command: Command {
            frame: context.tick,
            yaw: 16384,
            ..Command::default()
        },
        direction: [1.0, 0.0, 0.0],
        shot_frame: 999,
        reach: 100.0,
        hit: RIFLE,
        ray_profile: None,
        direct_volley: None,
    };
    let fire = |combat: &mut Combat, scene: &mut PreparedScene| {
        let predicate = rifle_predicate(combat, scene);
        combat
            .hitscan(scene, shot.clone(), SHOOTER, context, |_| true, predicate)
            .unwrap()
    };
    let wound = Death {
        time: 0.0,
        frame: 0,
        killer: 0,
    };
    combat.targets[friendly]
        .vitals
        .lock()
        .unwrap()
        .damage(100.0, wound);
    for (given, total) in [(70.0, full - 30.0), (30.0, full)] {
        let hit = fire(&mut combat, &mut scene).expect("the friendly bot heals");
        assert_eq!(
            (hit.bot, hit.healed, hit.remaining, hit.notices, hit.death),
            (friendly_bot, given, total, [None, None], None)
        );
        assert_eq!(hit.health.entity, friendly_bot);
    }
    let hit = fire(&mut combat, &mut scene).expect("the enemy behind takes the dart");
    assert_eq!(
        (hit.bot, hit.healed, hit.remaining),
        (enemy_bot, 0.0, 130.0)
    );
    assert_eq!(
        hit.notices[0],
        Some(CombatNotice::Hit {
            target: enemy_bot,
            dealt: 70.0,
            critical: false,
            killed: false,
            shot_frame: shot.shot_frame,
        })
    );
    assert_eq!(
        combat.targets[friendly].vitals.lock().unwrap().total(),
        full
    );

    // An allied player's body in front: struck while hurt, for the match
    // to heal; passed through at full health.
    let player = |hurt| PlayerTarget {
        published_hero: None,
        body: 0xa000_0201,
        velocity: None,
        owner: 0xa000_0200,
        possession: BodyPossession::same(Some(0xa000_0201)),
        team: 0,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
        pose: TargetPose {
            feet: [x - 4.0, y, z],
            height: 1.8,
            radius: 0.4,
            eye: 1.55,
            yaw: 0.0,
            shapes: None,
        },
        eye_position: None,
        dead: false,
        health: Some({
            let mut vitals = Vitals::empty();
            vitals
                .add_pool(
                    lucy_script::vitals::PoolKind::Health,
                    200.0,
                    if hurt { 100.0 } else { 200.0 },
                )
                .unwrap();
            vitals.health_snapshot()
        }),
        hardpoints: None,
        model_frames: None,
        tags: None,
        ai: None,
        dealt: Vec::new(),
        movement_parent: None,
    };
    combat.record_poses(&scene, &[player(true)], context.tick);
    assert!(fire(&mut combat, &mut scene).is_none());
    let [hit] = combat.take_player_hits().try_into().unwrap();
    assert_eq!(
        (hit.body, hit.amount, hit.heal, hit.critical),
        (0xa000_0201, 70.0, true, false)
    );
    combat.record_poses(&scene, &[player(false)], context.tick);
    assert_eq!(fire(&mut combat, &mut scene).unwrap().bot, enemy_bot);
    assert!(combat.take_player_hits().is_empty());

    // Her real shots carry an aura that makes the change itself (`0B95`
    // over half a second), so the shot makes none: neither on a bot nor on
    // a player. The Sleep Dart's aura takes no amount: its 5 stay its own.
    let takes = |aura| scene.graphs().aura(aura).unwrap().takes_amount;
    const SCOPED: u64 = 0x04a0_0000_0000_027b;
    assert!([SCOPED, 0x04a0_0000_0000_0266, 0x04a0_0000_0000_0267].map(takes) == [true; 3]);
    assert!(!takes(0x04a0_0000_0000_026f));
    let mut handed = shot.clone();
    handed.hit.aura = Some(SCOPED);
    let left = combat.targets[enemy].vitals.lock().unwrap().total();
    for body in [enemy_bot, 0xa000_0201] {
        combat.record_poses(&scene, &[player(body != enemy_bot)], context.tick);
        combat.take_auras();
        let predicate = rifle_predicate(&combat, &scene);
        let hit = combat
            .hitscan(
                &mut scene,
                handed.clone(),
                SHOOTER,
                context,
                |_| true,
                predicate,
            )
            .unwrap();
        assert!(hit.is_none() && combat.take_player_hits().is_empty());
        let [aura] = combat.take_auras().try_into().unwrap();
        assert_eq!((aura.body, aura.aura), (body, SCOPED));
    }
    assert_eq!(combat.targets[enemy].vitals.lock().unwrap().total(), left);

    // The hip dart flies (125 m/s) and heals the same.
    combat.record_poses(&scene, &[], context.tick);
    combat.targets[friendly]
        .vitals
        .lock()
        .unwrap()
        .damage(50.0, wound);
    let dart = ProjectileBallistics {
        speed: 125.0,
        lifetime: 0.8,
        range: None,
        definition: None,
        direct: Some(RIFLE),
        blast: None,
        actor_radii: ActorRadii {
            enemy: 0.0,
            ally: f64::from(0.3_f32),
        },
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
        dart.clone(),
        shot.origin,
        shot.direction,
        Some(context.tick),
    )
    .unwrap();
    flight.set_source(rifle_source());
    let mut hits = Vec::new();
    for tick in context.tick + 1..context.tick + 10 {
        let context = ShotContext { tick, ..context };
        let predicate = rifle_predicate(&combat, &scene);
        if combat
            .step_projectile(
                &mut scene,
                SHOOTER,
                None,
                &mut flight,
                context,
                &mut hits,
                predicate,
            )
            .unwrap()
            .is_some()
        {
            break;
        }
    }
    let [hit] = hits.try_into().ok().unwrap();
    assert_eq!(
        (hit.bot, hit.healed, hit.remaining, hit.notices),
        (friendly_bot, 50.0, full, [None, None])
    );

    // C82DE0 excludes the now-full ally before requerying, for projectile
    // contacts as for the scoped shot. The remaining enemy has 60 health.
    let mut flight =
        ProjectileFlight::new(dart, shot.origin, shot.direction, Some(context.tick)).unwrap();
    flight.set_source(rifle_source());
    let mut hits = Vec::new();
    for tick in context.tick + 1..context.tick + 10 {
        let predicate = rifle_predicate(&combat, &scene);
        let context = ShotContext { tick, ..context };
        if combat
            .step_projectile(
                &mut scene,
                SHOOTER,
                None,
                &mut flight,
                context,
                &mut hits,
                predicate,
            )
            .unwrap()
            .is_some()
        {
            break;
        }
    }
    let [hit] = hits.try_into().ok().unwrap();
    assert_eq!((hit.bot, hit.healed, hit.remaining), (enemy_bot, 0.0, 0.0));
    assert!(hit.death.is_some());
    assert_eq!(
        combat.targets[friendly].vitals.lock().unwrap().total(),
        full
    );
}

/// A projectile deals with its shooter's dealt modifiers as he held them
/// at its launch (the client copies `0317`/`0319` into it at its creation,
/// `sub_7FF789A32900`): Ana's dart launched under Nano Boost's +0.5
/// (`0B9F` st19) deals 70 × 1.5 though the boost ended in flight, and one
/// launched before the boost began deals 70. Mercy's damage boost on the
/// shooter (`006C` st6: +`#174`, 0.3 from rid16, credited to Mercy) makes
/// his hitscan shot deal 91, and Mercy is told the 21 it added
/// (`0D9A.025`, which her `006B` rid157 counts).
#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn a_projectile_deals_with_the_modifiers_of_its_launch() {
    use crate::projectile_flight::ProjectileFlight;
    use lucy_script::vm::CombatMod;

    const DART: HitDefinition = HitDefinition {
        physical: PhysicalImpact::NONE,
        amount: 70.0,
        loadout: Some(0x0b90_0000_0000_00e3),
        critical: 1.0,
        falloff: None,
        allies: true,
        damage: true,
        filter: None,
        aura: None,
        tags: DamageTags::NONE,
        knockback: None,
    };
    const MERCY: u32 = 0xa000_0201;
    let assets = SceneAssets::load(lucy_testkit::runtime_dir()).unwrap();
    let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
    let enemy = scene
        .bots()
        .iter()
        .position(|bot| bot.spawn.team == 1)
        .unwrap();
    let enemy_bot = scene.bots()[enemy].entity;
    let [x, y, z] = scene.bots()[enemy].position;
    let boost = |credit, value| CombatMod {
        kind: lucy_script::vm::DAMAGE_DEALT,
        value,
        multiplies: false,
        required: Vec::new(),
        exempt: vec![0x0d80_0000_0000_3fce],
        added: Vec::new(),
        owner: SHOOTER.source,
        credit,
        identifier: Value::Null,
        capped: false,
        party: None,
    };
    let player = |body, dealt| PlayerTarget {
        published_hero: None,
        body,
        velocity: None,
        owner: body & !0xff,
        possession: BodyPossession::same(Some(body)),
        team: 0,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
        pose: TargetPose {
            feet: [x - 20.0, y, z + 10.0],
            height: 1.8,
            radius: 0.4,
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
        dealt,
        movement_parent: None,
    };
    let nano = || player(SHOOTER.source, vec![boost(SHOOTER.source, 0.5)]);
    let plain = || player(SHOOTER.source, Vec::new());
    let dart = ProjectileBallistics {
        speed: 125.0,
        lifetime: 0.8,
        range: None,
        definition: None,
        direct: Some(DART),
        blast: None,
        actor_radii: lucy_script::weapons::ActorRadii {
            enemy: 0.0,
            ally: 0.0,
        },
        body_continuations: 0,
        map_radius: 0.0,
        gravity: 0.0,
        stick: None,
        bounce: None,
        landing: None,
        unmodelled: Vec::new(),
        ray_profile: None,
    };
    let context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick: 1000,
        now: Duration::from_secs(4),
    };
    let origin = [x - 8.0, y + 1.2, z];
    // Launched as `launch`, then flown as `flown` until it hits the bot.
    let fly = |launch: PlayerTarget, flown: PlayerTarget| {
        // These are independent launch scenarios. Combat no longer owns
        // reset health: each one needs fresh authoritative native pools.
        let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
        let mut combat = Combat::new(&scene);
        combat.record_poses(&scene, &[launch], context.tick);
        let mut flight =
            ProjectileFlight::new(dart.clone(), origin, [1.0, 0.0, 0.0], Some(context.tick))
                .unwrap();
        let mut hits = Vec::new();
        for tick in context.tick + 1..context.tick + 20 {
            let context = ShotContext { tick, ..context };
            let end = combat
                .step_projectile(
                    &mut scene,
                    SHOOTER,
                    None,
                    &mut flight,
                    context,
                    &mut hits,
                    |_, _, _| false,
                )
                .unwrap();
            if end.is_some() {
                break;
            }
            combat.record_poses(&scene, std::slice::from_ref(&flown), tick);
        }
        let [hit] = hits.try_into().ok().unwrap();
        assert_eq!(hit.bot, enemy_bot);
        hit.damage.unwrap().dealt
    };
    assert_eq!(fly(nano(), plain()), 105.0);
    assert_eq!(fly(plain(), nano()), 70.0);

    // Mercy's boost on the shooter: his rifle shot deals 91.
    let mut combat = Combat::new(&scene);
    let boosted = player(SHOOTER.source, vec![boost(MERCY, 0.3)]);
    combat.record_poses(&scene, &[boosted], context.tick);
    let shot = PosedHitscan {
        actor_radii: lucy_script::weapons::ActorRadii::default(),
        map_radius: 0.0,
        shot: None,
        source: SHOOTER.source,
        origin,
        command: Command {
            frame: context.tick,
            yaw: 16384,
            ..Command::default()
        },
        direction: [1.0, 0.0, 0.0],
        shot_frame: 999,
        reach: 100.0,
        hit: DART,
        ray_profile: None,
        direct_volley: None,
    };
    let hit = combat
        .hitscan(
            &mut scene,
            shot.clone(),
            SHOOTER,
            context,
            |_| true,
            |_, _, _| false,
        )
        .unwrap()
        .unwrap();
    assert_eq!((hit.bot, hit.damage.unwrap().dealt), (enemy_bot, 91.0));
    let [notice] = combat.take_messages().try_into().unwrap();
    assert_eq!(
        (notice.sender, notice.target, notice.message),
        (SHOOTER.source, MERCY, lucy_script::vm::MODIFIED)
    );
    let Some(&Value::Float(added)) = notice.parameters.get(&0x74d) else {
        panic!("{notice:?}");
    };
    assert!((added - 21.0).abs() < 1e-9, "{added}");
    assert_eq!(
        notice.parameters.get(&0x5c),
        Some(&Value::Entity(enemy_bot))
    );
}

fn rifle_source() -> ShotEvent {
    ShotEvent {
        entity: SHOOTER.source,
        creator: SHOOTER.source,
        instance: 1,
        graph: 0x0b94,
        raw_state: 0,
        frame: 1000,
        time_ms: 16000,
        activation: 1,
        activation_ms: 16000,
        ordinal: 0,
        spread: None,
    }
}

/// The real Ana predicate, evaluated in the same Component context as a
/// firing body, against this test scene's current native target facts.
fn rifle_predicate(
    combat: &Combat,
    scene: &PreparedScene,
) -> impl FnMut(&ShotEvent, HitFilterPath, u32) -> bool + use<> {
    use lucy_script::{
        graph::GraphStore,
        vm::{Component, MAX_INIT_WORK, Root, Site, World},
    };
    use serde_json::json;
    struct Targets(Vec<TargetCandidate>);
    impl World for Targets {
        fn target_candidates(&self, _site: Site) -> Option<&[TargetCandidate]> {
            Some(&self.0)
        }
        fn entity_team(&self, _site: Site, entity: u32) -> Option<i64> {
            if entity == SHOOTER.source {
                return Some(i64::from(SHOOTER.team));
            }
            self.0
                .iter()
                .find(|target| target.entity == entity)?
                .team
                .map(i64::from)
        }
        fn entity_filter_flags(&self, _site: Site, entity: u32) -> Option<u64> {
            self.0
                .iter()
                .find(|target| target.entity == entity)
                .map(TargetCandidate::filter_word)
        }
    }
    let parameter = |id| {
        json!({"$":"STU_919FD47C", "m_expression":{
        "m_opcodes":[13,0,0],"m_dynamicVars":[{"$":"STUConfigVarDynamic",
        "m_identifier":id,"m_60DB8F99":0}]}})
    };
    let filter = json!({"$":"STUConfigVarFilter", "m_84065FD1":0x3fff_ffff,
        "m_condition":{"$":"STU_919FD47C", "m_expression":{
            "m_opcodes":[14,0,3,7,14,1,14,2,34,0]}, "m_configVars":[
                {"$":"STU_A58C1E63","m_target":parameter(8),"m_source":parameter(10)},
                {"$":"STU_32E6E4D8","m_entity":parameter(8)},
                {"$":"STU_7D7D2470","m_entity":parameter(8)}]}});
    let graphs = GraphStore::from_json(
        &serde_json::to_vec(&json!({
            "version":1,"graphs":[{"index":0x0b94,"items":1,
                "nodes":[{"pos":0,"class":"STUStatescriptStateWeaponVolley", "uid":0,
                    "rid":0,"remote":-1,"state":0,"client_only":false,"server_only":false,
                    "fields":{"m_2BBEEAB8":true,"m_6396149F":{"m_DBAC4DDB":filter}}}],
                "states":[0],"entries":[],"remote":[],"sync_vars":[],"containers":{},
                "unknown_nodes":[],"fields":{},"header":{"m_nodesBitCount":1,
                    "m_statesBitCount":1,"m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1}}],
            "bodies":{},"missing":[]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut world = Targets(combat.target_candidates(scene));
    let component = Component::start(
        Arc::new(graphs),
        SHOOTER.source,
        Variables::new(),
        vec![Root::new(1, 0x0b94)],
        1000,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    move |shot, path, candidate| {
        component
            .passes_weapon_filter(shot, path, candidate, &mut world)
            .unwrap()
    }
}

#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn zero_amount_healing_hits_deliver_aura_without_enemy_damage_or_combat_credit() {
    const AURA: u64 = 0x04a0_0000_0000_02c8;
    let mut scene = SceneAssets::load(lucy_testkit::runtime_dir())
        .unwrap()
        .prepare(GameMap::practice_range())
        .unwrap();
    let friendly = scene
        .bots()
        .iter()
        .position(|bot| bot.spawn.team == 0)
        .unwrap();
    let enemy = scene
        .bots()
        .iter()
        .position(|bot| bot.spawn.team == 1)
        .unwrap();
    let [x, y, z] = scene.bots()[friendly].position;
    scene.bots_mut()[enemy].position = [x - 2.0, y, z];
    let friendly_body = scene.bots()[friendly].entity;
    let mut combat = Combat::new(&scene);
    let context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick: 1000,
        now: Duration::from_secs(4),
    };
    combat.record_poses(&scene, &[], context.tick);
    let before = combat.targets[enemy].vitals.lock().unwrap().total();
    let shot = PosedHitscan {
        direct_volley: None,
        actor_radii: ActorRadii {
            enemy: 0.0,
            ally: f64::from(0.3_f32),
        },
        map_radius: 0.0,
        shot: None,
        source: SHOOTER.source,
        origin: [x - 8.0, y + 1.2, z],
        direction: [1.0, 0.0, 0.0],
        command: Command {
            frame: 1000,
            ..Command::default()
        },
        shot_frame: 1000,
        reach: 20.0,
        ray_profile: None,
        hit: HitDefinition {
            physical: PhysicalImpact::NONE,
            knockback: None,
            amount: 0.0,
            loadout: None,
            critical: 1.0,
            falloff: None,
            tags: DamageTags::NONE,
            allies: true,
            damage: false,
            filter: None,
            aura: Some(AURA),
        },
    };
    assert!(
        combat
            .hitscan(
                &mut scene,
                shot.clone(),
                SHOOTER,
                context,
                |_| true,
                |_, _, _| false
            )
            .unwrap()
            .is_none()
    );
    let auras = combat.take_auras();
    assert_eq!(auras.len(), 1);
    assert_eq!(
        (auras[0].body, auras[0].aura, auras[0].instigator),
        (friendly_body, AURA, SHOOTER.source)
    );
    assert!(combat.take_tracked_stats().is_empty());
    assert!(combat.take_player_hits().is_empty());
    assert!(combat.take_messages().is_empty());
    assert_eq!(combat.targets[enemy].vitals.lock().unwrap().total(), before);

    let mut flight = ProjectileFlight::new(
        ProjectileBallistics {
            speed: 125.0,
            lifetime: 1.0,
            range: None,
            definition: None,
            direct: Some(shot.hit),
            blast: None,
            actor_radii: shot.actor_radii,
            body_continuations: 0,
            map_radius: 0.0,
            gravity: 0.0,
            stick: None,
            bounce: None,
            landing: None,
            unmodelled: Vec::new(),
            ray_profile: None,
        },
        shot.origin,
        shot.direction,
        Some(context.tick),
    )
    .unwrap();
    let mut hits = Vec::new();
    for tick in 1001..1020 {
        if combat
            .step_projectile(
                &mut scene,
                SHOOTER,
                None,
                &mut flight,
                ShotContext { tick, ..context },
                &mut hits,
                |_, _, _| false,
            )
            .unwrap()
            .is_some()
        {
            break;
        }
    }
    assert!(hits.is_empty());
    let auras = combat.take_auras();
    assert_eq!(auras.len(), 1);
    assert_eq!(
        (auras[0].body, auras[0].aura, auras[0].instigator),
        (friendly_body, AURA, SHOOTER.source)
    );
    assert!(combat.take_tracked_stats().is_empty());
    assert!(combat.take_messages().is_empty());
    assert_eq!(combat.targets[enemy].vitals.lock().unwrap().total(), before);
}

fn direct_force_event() -> ShotEvent {
    ShotEvent {
        entity: SHOOTER.source,
        creator: SHOOTER.source,
        instance: 3,
        graph: 0x1513,
        raw_state: 38,
        frame: 1000,
        time_ms: 16000,
        activation: 4,
        activation_ms: 16000,
        ordinal: 0,
        spread: None,
    }
}

#[test]
fn direct_force_is_once_per_victim_per_volley_not_once_per_pellet() {
    let shot = direct_force_event();
    let volley = DirectHitVolley::new(shot);
    assert_eq!((0..15).filter(|_| volley.claim(0xa000_0201)).count(), 1);
    assert!(volley.claim(0xa000_0301));
    let next = DirectHitVolley::new(ShotEvent {
        activation: 5,
        ordinal: 1,
        ..shot
    });
    assert_ne!(volley.key, next.key);
    assert!(next.claim(0xa000_0201));
    assert_eq!(volley.key.source, SHOOTER.source);
    assert_eq!(
        (volley.key.instance, volley.key.raw_state, volley.key.frame),
        (3, 38, 1000)
    );
}

#[test]
fn direct_force_cap_precedes_victim_mover_scale_and_uses_current_velocity() {
    use lucy_physics::{
        collision::index::TriangleIndex,
        contact::world::ContactWorld,
        mover::{
            Mover,
            modifiers::{Modifier, ModifierKey, Operation},
            settings::MoverSettings,
        },
    };
    use std::collections::BTreeMap;
    let settings = MoverSettings {
        gravity_scale: 0.0,
        decel_air_per_speed: 0.0,
        ..MoverSettings::default()
    };
    let mut mover = Mover::new(
        settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0, 20.0, 0.0],
        0,
        u16::MAX,
    )
    .unwrap();
    let rays = TriangleIndex::new([]).unwrap();
    let key = ModifierKey {
        instance: 1,
        state: 1,
        slot: 0,
    };
    mover.track_modifiers(
        0,
        &BTreeMap::from([(
            key,
            Modifier {
                index: 26,
                operation: Operation::Set,
                value: 0.5,
                priority: 0.0,
            },
        )]),
    );
    let advance = |mover: &mut Mover, frame| {
        mover
            .step(
                &rays,
                Command {
                    frame,
                    ..Command::default()
                },
                0.016,
                |_, _| {},
            )
            .unwrap();
    };
    advance(&mut mover, 1);
    assert_eq!(mover.knockback_scale(), 0.5);
    assert!(queue_hit_force(&mut mover, [20.0, 0.0, 0.0], 14.0));
    advance(&mut mover, 2);
    assert_eq!(mover.pose().velocity[0], 7.0);
    assert!(queue_hit_force(&mut mover, [20.0, 0.0, 0.0], 14.0));
    advance(&mut mover, 3);
    assert_eq!(mover.pose().velocity[0], 10.5);
    assert!(!queue_hit_force(&mut mover, [20.0, 0.0, 0.0], 0.0));
    mover.track_modifiers(
        3,
        &BTreeMap::from([(
            key,
            Modifier {
                index: 26,
                operation: Operation::Set,
                value: 0.0,
                priority: 0.0,
            },
        )]),
    );
    advance(&mut mover, 4);
    assert!(!queue_hit_force(&mut mover, [20.0, 0.0, 0.0], 14.0));
}

#[test]
#[ignore = "requires a derived 104319 Practice Range scene"]
fn direct_hit_pellets_preserve_damage_and_tags_but_queue_one_enemy_force() {
    use lucy_script::weapons::{DirectHitForce, ForceOrigin, Knockback};
    let mut scene = SceneAssets::load(lucy_testkit::runtime_dir())
        .unwrap()
        .prepare(GameMap::practice_range())
        .unwrap();
    let mut combat = Combat::new(&scene);
    let body = 0xa000_0201;
    let pose = TargetPose {
        feet: [10.0, 0.0, 0.0],
        height: 2.0,
        radius: 0.5,
        eye: 1.55,
        yaw: 0.0,
        shapes: None,
    };
    let target = |team, dead| PlayerTarget {
        published_hero: None,
        owner: body & !0xff,
        possession: BodyPossession::same(Some(body)),
        body,
        movement_parent: None,
        team,
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000 << team, dead),
        pose: pose.clone(),
        eye_position: None,
        velocity: Some(lucy_script::vm::BodyVelocity::unparented([0.0; 3])),
        dead,
        health: None,
        tags: None,
        hardpoints: None,
        model_frames: None,
        ai: None,
        dealt: Vec::new(),
    };
    let force = Arc::new(DirectHitForce {
        origin: Some(ForceOrigin::Point([0.0; 3])),
        vector: Some([20.0, 0.0, 0.0]),
        radial: Some(Knockback {
            away: 20.0,
            upward: 0.0,
            lift: 5.0,
            away_rings: vec![(8.0, 1.0), (15.0, 0.0)],
            upward_rings: vec![(8.0, 1.0), (15.0, 0.0)],
        }),
        speed_cap: 20.0,
        flag_9b350209: true,
    });
    let tags: DamageTags = [0x0d80_0000_0000_03bf, 0x0d80_0000_0000_09a2]
        .into_iter()
        .collect();
    let ray = HitscanShot::along(
        [0.0, 1.0, 0.0],
        [1.0, 0.0, 0.0],
        100.0,
        HitDefinition {
            physical: PhysicalImpact::NONE,
            amount: 6.0,
            loadout: None,
            critical: 1.0,
            falloff: None,
            tags,
            allies: false,
            damage: true,
            filter: None,
            aura: None,
            knockback: Some(force),
        },
        ActorRadii::default(),
        0.0,
    );
    let victim = crate::hitscan::ActorTarget {
        entity: body,
        pose: pose.clone(),
        relation: crate::hitscan::TargetRelation::Enemy,
    };
    let impact = ray
        .resolve(&[victim], None, |_| true, |_, _, _, _| Ok(None))
        .unwrap()
        .and_then(ShotContact::body)
        .unwrap();
    let context = ShotContext {
        quanta: RETAIL_QUANTA,
        tick: 1000,
        now: Duration::from_secs(16),
    };
    for (team, dead, pushes, damages) in [(1, false, 1, 15), (0, false, 0, 0), (1, true, 0, 0)] {
        combat.record_poses(&scene, &[target(team, dead)], context.tick);
        let volley = DirectHitVolley::new(direct_force_event());
        for _ in 0..15 {
            combat.apply_impact(&mut scene, SHOOTER, 1000, None, context, &impact, None);
            combat.apply_direct_force(&mut scene, SHOOTER, &impact, Some(&volley), 1000);
        }
        let hits = combat.take_player_hits();
        assert_eq!(hits.len(), damages);
        assert!(hits.iter().all(|hit| hit.amount == 6.0 && hit.tags == tags));
        let queued = combat.take_player_pushes();
        assert_eq!(queued.len(), pushes);
        assert!(
            queued
                .iter()
                .all(|push| push.speed_cap == Some(20.0) && push.push[0] < 20.0)
        );
    }
    let invalid = Impact {
        entity: 0xffff_ffff,
        ..impact
    };
    combat.apply_direct_force(&mut scene, SHOOTER, &invalid, None, 1000);
    assert!(combat.take_player_pushes().is_empty());
}

#[test]
fn direct_force_rings_use_center_distance_not_the_lifted_segment_distance() {
    let pose = TargetPose {
        feet: [10.0, 0.0, 0.0],
        height: 6.0,
        radius: 0.5,
        eye: 5.0,
        yaw: 0.0,
        shapes: None,
    };
    let (line, distance) = direct_force_line(&pose, [0.0; 3]);
    assert_eq!(distance, 109.0_f64.sqrt() - 0.5);
    assert!((line[1] / line[0] - (2.0 + f64::from(0.2_f32)) / 10.0).abs() < 1e-12);
    let (line, distance) = direct_force_line(&pose, [0.0, 4.0, 0.0]);
    assert_eq!(distance, 101.0_f64.sqrt() - 0.5);
    assert!((line[1] / line[0] - f64::from(0.2_f32) / 10.0).abs() < 1e-12);
}
