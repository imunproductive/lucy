use super::*;
use crate::{instance::RETAIL_QUANTA, scene::PlayerCard, scene_assets::SceneAssets};
use lucy_content::{
    heroes::SOLDIER,
    maps::GameMap,
    parameters::{CLIENT_GAME_MESSAGE, PICK_HERO},
};
use lucy_core::{bits::BitReader, tick::FIRST_TICK};
use lucy_physics::{
    collision::index::TriangleIndex, contact::world::ContactWorld, mover::settings::MoverSettings,
};
use lucy_script::{
    codecs::CodecTable,
    graph::GraphStore,
    timeline::FRAME_MS,
    vm::{Component, EmptyWorld, MAX_INIT_WORK, Root},
    weapons::PhysicalImpact,
};
use lucy_wire::{
    commands::{FIRE, SUBFRAME},
    entity::{ComponentValue, MAX_ENTITY_RECORDS, Movement},
    jam::codec::{Fields, Value},
};
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

fn forward(frame: u32) -> Command {
    Command {
        frame,
        forward: 127,
        ..Command::default()
    }
}

#[test]
fn actor_movement_waits_for_create_ack_and_uses_only_the_latest_live_pose() {
    use crate::egress::PacketDelivery;
    use lucy_wire::entity::{Create, MovementParent, NO_INPUT};

    const ACTOR: u32 = 0x8f00_0042;
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(FIRST_TICK);
    let mut create = Create::new(1, vec![]);
    let parented = Movement {
        position: [1.0, 2.0, 3.0],
        yaw: -100,
        pitch: 200,
        euler_pitch: -400,
        euler_roll: 300,
        parent: Some(MovementParent {
            entity: 0x8000_0010,
            node: 7,
        }),
        input_frame: Some(NO_INPUT),
        ..Movement::default()
    };
    create.movement = Some(parented);
    let update = |world: &mut WorldDelivery, create: &Create| {
        world.update_made(
            MadeBy::Spawned,
            None,
            &[MadeView {
                entity: ACTOR,
                definition: 1,
                position: [0.0; 3],
                frame: None,
                create: Some(create),
            }],
        );
    };
    update(&mut world, &create);
    assert!(world.actor_movements().next().is_none());
    let ready = &world.ready()[0];
    let record = ready.tracked();
    let index = ready.index;
    world.sent(&[index]);
    assert!(world.actor_movements().next().is_none());
    world.acknowledge(
        DeliveryReport {
            requeued_reliable: 0,
            packets: vec![PacketDelivery {
                sequence: 0,
                arrived: true,
                records: vec![record],
            }],
        },
        Duration::ZERO,
    );
    assert_eq!(
        world.actor_movements().collect::<Vec<_>>(),
        [EntityUpdate {
            entity: ACTOR,
            movement: Some(parented),
            ..EntityUpdate::default()
        }]
    );
    assert!(
        world.ready().is_empty(),
        "movement must not enter reliable queues"
    );

    let moved = Movement {
        position: [4.0, 5.0, 6.0],
        parent: None,
        ..parented
    };
    create.movement = Some(moved);
    update(&mut world, &create);
    assert_eq!(
        world.actor_movements().collect::<Vec<_>>(),
        [EntityUpdate {
            entity: ACTOR,
            movement: Some(moved),
            ..EntityUpdate::default()
        }]
    );
    assert!(
        world.ready().is_empty(),
        "a pose change must not repeat the create"
    );

    // An entity without component 28: no record may follow its create.
    create.movement = None;
    update(&mut world, &create);
    assert!(world.actor_movements().next().is_none());

    create.movement = Some(moved);
    update(&mut world, &create);
    world.update_made(MadeBy::Spawned, None, &[]);
    assert!(world.actor_movements().next().is_none());
    assert!(world.spawned_movement.is_empty());
    assert!(
        world
            .ready()
            .iter()
            .all(|ready| ready.record.update.movement.is_none())
    );
}

#[test]
fn bot_health_replaces_stale_packets_and_revives_the_existing_identity() {
    use crate::{bots::BOT_ENTITY, egress::PacketDelivery};
    use lucy_script::vitals::health;
    use lucy_wire::entity::Create;
    let bot = BOT_ENTITY;
    let create = |entity| EntityUpdate {
        entity,
        operation: Some(Operation::Create(Box::new(Create::new(1, vec![])))),
        ..EntityUpdate::default()
    };
    let health_update = |now| EntityUpdate {
        entity: bot,
        operation: Some(Operation::Update(vec![
            health(now, 200.0, 0.0, 0.0),
            filter_component(crate::scene::body_filter(
                lucy_script::vm::BodyRole::TrainingBot,
                0,
                now == 0.0,
            )),
        ])),
        ..EntityUpdate::default()
    };
    let send = |world: &mut WorldDelivery, index: usize| {
        let ready = &world.ready()[index];
        let record = ready.tracked();
        let queue_index = ready.index;
        world.sent(&[queue_index]);
        record
    };
    let resolve = |world: &mut WorldDelivery, record, arrived| {
        world.acknowledge(
            DeliveryReport {
                requeued_reliable: 0,
                packets: vec![PacketDelivery {
                    sequence: 0,
                    arrived,
                    records: vec![record],
                }],
            },
            Duration::ZERO,
        );
    };
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(FIRST_TICK);
    world.bots.insert(bot);
    world.push(Record::new(create(bot), Delivery::BotCreate));
    world.queue_health(health_update(160.0));
    assert_eq!(world.ready().len(), 1);
    assert!(!world.identity_ready(bot));
    let spawn = send(&mut world, 0);
    assert!(world.ready().is_empty());
    // A death and revival before the initial create's ACK supersede the
    // old health without replacing the create or losing its identity.
    world.queue_health(health_update(0.0));
    world.queue_health(health_update(200.0));
    assert!(world.ready().is_empty());
    resolve(&mut world, spawn, true);
    assert!(world.identity_ready(bot));
    assert_eq!(world.ready()[0].record.update, health_update(200.0));

    let earlier_health = send(&mut world, 0);
    world.queue_health(health_update(0.0));
    resolve(&mut world, earlier_health, false);
    let ready = world.ready();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].record.update, health_update(0.0));
    let terminal = send(&mut world, 0);
    resolve(&mut world, Arc::clone(&terminal), false);
    assert!(world.health_pending(bot));
    let terminal_retry = send(&mut world, 0);
    assert!(Arc::ptr_eq(&terminal, &terminal_retry));
    resolve(&mut world, terminal_retry, true);
    assert!(!world.health_pending(bot));

    world.queue_health(health_update(200.0));
    assert!(world.identity_ready(bot));
    let ready = world.ready();
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].record.update, health_update(200.0));
    let revival = send(&mut world, 0);
    // A duplicate loss report for the old life's health cannot revive it
    // in the queue or undo the retained body's create ACK.
    resolve(&mut world, terminal, false);
    assert!(world.ready().is_empty());
    assert!(world.health_pending(bot));
    resolve(&mut world, Arc::clone(&revival), false);
    let retry = send(&mut world, 0);
    assert!(Arc::ptr_eq(&revival, &retry));
    resolve(&mut world, retry, true);
    assert!(!world.health_pending(bot));
    assert!(world.identity_ready(bot));
    assert_eq!(world.bots, HashSet::from([bot]));
    assert_eq!(world.created, HashSet::from([bot]));
    assert!(world.ready().is_empty());
}

/// A bot can be struck by a client's command, and block his body, only once
/// the datagram with its first movement record arrived (the client draws it
/// from its movement records) and the command came in a later datagram; a
/// lost first record waits for the next one. Its create's arrival alone
/// isn't enough.
#[test]
fn a_bot_is_struck_only_by_commands_made_after_its_first_movement_arrived() {
    use crate::bots::BOT_ENTITY;
    let [bot, other] = [BOT_ENTITY, BOT_ENTITY + 1];
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(100);
    for entity in [bot, other] {
        world.bots.insert(entity);
        world.created.insert(entity);
    }
    let moving = |entity| EntityUpdate {
        entity,
        movement: Some(Movement::default()),
        ..EntityUpdate::default()
    };
    let frames = |range: std::ops::RangeInclusive<u32>| range.map(forward).collect::<Vec<_>>();
    let mut egress = GameEgress::default();
    world.queue_commands(100, &frames(100..=103));
    assert!(world.identity_ready(bot));
    assert!(!world.bot_shown(bot, 104));

    // Datagram 5 carries both bots' first records; 6 the next ones.
    for sequence in [5, 6] {
        let sent = world
            .send_frame(
                100 + sequence,
                vec![moving(bot), moving(other)],
                false,
                None,
                &mut egress,
                |_| Ok::<_, ()>(sequence),
            )
            .unwrap();
        assert_eq!(
            sent.records,
            [RecordSource::Movement(0), RecordSource::Movement(1)]
        );
    }
    // The client has seen up to 4: nothing about 5 yet.
    world.acknowledge_movement(5, 0b1);
    world.queue_commands(104, &frames(104..=105));
    assert!(!world.bot_shown(bot, 106));
    // 5 arrived: commands of this datagram (106, 107) were made before
    // the client could draw the bot; those of the next one after it.
    world.acknowledge_movement(6, 0b1);
    world.queue_commands(106, &frames(106..=107));
    assert!(!world.bot_shown(bot, 107));
    assert!(world.bot_shown(bot, 108));
    assert!(world.bot_shown(other, 108));
    // The bodies that block his body: another player's for every command,
    // a bot only for the commands made with it drawn (after 107), one his
    // client doesn't draw for none.
    let capsule = |x: f32| CapsulePose {
        position: [x, 0.0, 0.0],
        radius: 0.4,
        top: 1.6,
    };
    world.set_blockers(vec![
        Blocker {
            capsule: capsule(3.0),
            bot: Some(bot),
        },
        Blocker {
            capsule: capsule(2.0),
            bot: Some(BOT_ENTITY + 2),
        },
        Blocker {
            capsule: capsule(1.0),
            bot: None,
        },
    ]);
    assert_eq!(world.blockers, [capsule(1.0), capsule(3.0)]);
    assert_eq!(world.blockers_from, [None, Some(107)]);

    // Death/revival keeps the acknowledged movement identity. Another
    // bot's first record (datagram 7) is lost; 8 went while 7 was pending,
    // so the next one counted is 9's.
    for health in [0.0, 200.0] {
        world.queue_health(EntityUpdate {
            entity: bot,
            operation: Some(Operation::Update(vec![lucy_script::vitals::health(
                health, 200.0, 0.0, 0.0,
            )])),
            ..EntityUpdate::default()
        });
        assert!(world.bot_shown(bot, 108));
    }
    let unseen = BOT_ENTITY + 15;
    world.bots.insert(unseen);
    world.created.insert(unseen);
    for sequence in [7, 8] {
        world
            .send_frame(
                100 + sequence,
                vec![moving(unseen)],
                false,
                None,
                &mut egress,
                |_| Ok::<_, ()>(sequence),
            )
            .unwrap();
    }
    world.acknowledge_movement(9, 0b01);
    world.queue_commands(108, &frames(108..=109));
    assert!(!world.bot_shown(unseen, 110));
    world
        .send_frame(110, vec![moving(unseen)], false, None, &mut egress, |_| {
            Ok::<_, ()>(9)
        })
        .unwrap();
    world.acknowledge_movement(10, 0b1);
    world.queue_commands(110, &frames(110..=110));
    assert!(!world.bot_shown(unseen, 110));
    assert!(world.bot_shown(unseen, 111));
    assert!(world.bot_shown(bot, 111));
}

/// The initial controller's component 44 keeps naming the same body through
/// death/revival, even when its create is lost. No relink or new create is
/// required once the initial identities arrive.
#[test]
fn a_bots_initial_controller_identity_survives_death_and_revival() {
    use crate::{
        bots::{BOT_CONTROLLER_ENTITY, BOT_ENTITY},
        egress::PacketDelivery,
    };
    use lucy_wire::entity::{Component, ComponentValue, Create};
    let controller = BOT_CONTROLLER_ENTITY;
    let bot = BOT_ENTITY;
    let create = |entity| EntityUpdate {
        entity,
        operation: Some(Operation::Create(Box::new(Create::new(1, vec![])))),
        ..EntityUpdate::default()
    };
    let controller_create = EntityUpdate {
        entity: controller,
        operation: Some(Operation::Create(Box::new(Create::new(
            1,
            vec![Component {
                index: 44,
                fields: vec![Some(ComponentValue::Entity(bot)); 3],
            }],
        )))),
        ..EntityUpdate::default()
    };
    let health = |now| EntityUpdate {
        entity: bot,
        operation: Some(Operation::Update(vec![lucy_script::vitals::health(
            now, 200.0, 0.0, 0.0,
        )])),
        ..EntityUpdate::default()
    };
    let ready = |world: &WorldDelivery| -> Vec<EntityUpdate> {
        world
            .ready()
            .iter()
            .map(|item| item.record.update.clone())
            .collect()
    };
    let send = |world: &mut WorldDelivery| {
        let ready = &world.ready()[0];
        let record = ready.tracked();
        let index = ready.index;
        world.sent(&[index]);
        record
    };
    let resolve = |world: &mut WorldDelivery, record, arrived| {
        world.acknowledge(
            DeliveryReport {
                requeued_reliable: 0,
                packets: vec![PacketDelivery {
                    sequence: 0,
                    arrived,
                    records: vec![record],
                }],
            },
            Duration::ZERO,
        );
    };
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(FIRST_TICK);
    world.bots.insert(bot);
    world.push(Record::new(create(bot), Delivery::BotCreate));
    world.push(Record::baseline(controller_create.clone()));
    assert_eq!(ready(&world), [create(bot), controller_create.clone()]);
    let body_create = send(&mut world);
    let initial_controller = send(&mut world);
    assert!(ready(&world).is_empty());

    // Health must still wait for the late initial body ACK, but reviving
    // the body cannot invalidate either in-flight initial create.
    world.queue_health(health(0.0));
    world.queue_health(health(200.0));
    assert!(ready(&world).is_empty());
    resolve(&mut world, body_create, true);
    resolve(&mut world, Arc::clone(&initial_controller), false);
    // Reliable retries retain their original queue slot, before the health
    // update that waited for the body's create acknowledgement.
    assert_eq!(ready(&world), [controller_create.clone(), health(200.0)]);
    let controller_retry = send(&mut world);
    let revived = send(&mut world);
    assert!(Arc::ptr_eq(&initial_controller, &controller_retry));
    resolve(&mut world, revived, true);
    resolve(&mut world, controller_retry, true);
    assert!(world.identity_ready(bot));
    assert!(world.identity_ready(controller));
    assert_eq!(world.created, HashSet::from([bot, controller]));

    for now in [0.0, 200.0] {
        world.queue_health(health(now));
        assert_eq!(ready(&world), [health(now)]);
        let update = send(&mut world);
        resolve(&mut world, update, true);
        assert!(world.identity_ready(bot));
        assert!(world.identity_ready(controller));
        assert!(ready(&world).is_empty());
    }
}

#[test]
fn sparse_vm_work_retains_the_reference_release_and_timer_tail() {
    use BodyStep::{UnposedBoundary, UnposedTimer};
    assert_eq!(ScriptGap::before(100, 101).count(), 0);
    assert_eq!(
        ScriptGap::before(100, 102).collect::<Vec<_>>(),
        [(101, UnposedBoundary)]
    );
    assert_eq!(
        ScriptGap::before(100, 104).collect::<Vec<_>>(),
        [
            (101, UnposedBoundary),
            (102, UnposedTimer),
            (103, UnposedBoundary),
        ]
    );
    let frames = ScriptGap::before(100, 500).collect::<Vec<_>>();
    assert_eq!(frames.len(), 258);
    assert_eq!(frames[0], (101, UnposedBoundary));
    assert!(
        frames[1..257]
            .iter()
            .copied()
            .eq((243..499).map(|frame| (frame, UnposedTimer)))
    );
    assert_eq!(frames[257], (499, UnposedBoundary));
}

#[test]
fn native_command_window_keeps_duplicates_and_future_input_unacknowledged() {
    let (fresh, boundary) = command_prefix(
        Some(1000),
        1000,
        &[
            forward(1000),
            forward(1001),
            forward(1096),
            forward(1097),
            forward(20_000),
        ],
    );
    assert_eq!(fresh, [forward(1001), forward(1096)]);
    assert_eq!(boundary, None);

    let (fresh, boundary) = command_prefix(None, 1000, &[forward(MAX_LEASE_FRAME + 1)]);
    assert!(fresh.is_empty());
    assert_eq!(boundary, Some(MAX_LEASE_FRAME + 1));
    let (fresh, boundary) = command_prefix(
        None,
        MAX_LEASE_FRAME - 2,
        &[forward(MAX_LEASE_FRAME - 1), forward(MAX_LEASE_FRAME + 1)],
    );
    assert_eq!(fresh, [forward(MAX_LEASE_FRAME - 1)]);
    assert_eq!(boundary, Some(MAX_LEASE_FRAME + 1));
}

#[test]
fn overlapping_bursts_enqueue_each_frame_once_and_do_not_ack_pending_work() {
    let mut world = WorldDelivery::new(0xa000_0100);
    world.started = Some(1000);
    let first: Vec<_> = (980..1012).map(forward).collect();
    let next: Vec<_> = (1000..1032).map(forward).collect();
    world.queue_commands(1000, &first);
    world.queue_commands(1000, &next);
    world.queue_commands(1000, &first);
    let frames: Vec<_> = world
        .input
        .buffer
        .iter()
        .map(|work| {
            let InputWork::Command {
                command,
                pending: None,
                ..
            } = work
            else {
                panic!("fresh command");
            };
            command.frame
        })
        .collect();
    assert_eq!(frames, (980..1032).collect::<Vec<_>>());
    assert_eq!(world.command_ack(1000), 979);
    world.clear();
    assert!(!world.has_input_work());
    assert_eq!(world.command_ack(1001), 979);
}

#[test]
fn pending_queue_closes_after_the_prefix_at_a_boundary_or_capacity() {
    let mut input = InputQueue::default();
    input.commands(
        MAX_LEASE_FRAME - 2,
        &[forward(MAX_LEASE_FRAME - 1), forward(MAX_LEASE_FRAME + 1)],
    );
    assert!(input.closing);
    assert_eq!(input.admitted, Some(MAX_LEASE_FRAME - 1));
    assert!(matches!(
        input.work.pop_front(),
        Some(InputWork::Command { .. })
    ));
    assert!(matches!(input.work.pop_front(), Some(InputWork::Leave)));

    let mut input = InputQueue::default();
    for frame in 1..=MAX_PENDING_INPUT as u32 + 2 {
        input.commands(frame, &[forward(frame)]);
    }
    assert_eq!(input.work.len(), MAX_PENDING_INPUT + 1);
    assert_eq!(input.admitted, Some(MAX_PENDING_INPUT as u32));
    assert!(matches!(input.work.back(), Some(InputWork::Leave)));
    assert_eq!(input.processed, None);
}

/// The frames and buttons the last ticks released (`InputQueue::release`).
fn released(input: &mut InputQueue) -> Vec<(u32, u32)> {
    input
        .work
        .drain(..)
        .filter_map(|work| match work {
            InputWork::Command { command, .. } => Some((command.frame, command.buttons)),
            _ => None,
        })
        .collect()
}

fn released_frames(input: &mut InputQueue) -> Vec<u32> {
    released(input)
        .into_iter()
        .map(|(frame, _)| frame)
        .collect()
}

/// One command a tick, in frame order, with one more in hand
/// (`BUFFER_TARGET`): a datagram a tick late still runs on time. A burst
/// runs all but `MAX_BUFFERED` at once; more than the target waiting for
/// `DRAIN_TICKS` ticks runs one more. (The clock flags follow the client's
/// lead, not the buffer: `the_clock_flags_follow_the_clients_lead`.)
#[test]
fn the_input_buffer_runs_a_command_a_tick_with_the_next_in_hand() {
    let mut input = InputQueue::default();
    // The first command waits a tick, so the next is in hand when it runs.
    input.commands(100, &[forward(100)]);
    input.release(1, true);
    assert!(released_frames(&mut input).is_empty());
    // Each datagram resends the window: the oldest runs, one waits.
    for frame in 101..110 {
        input.commands(frame, &[forward(frame - 1), forward(frame)]);
        input.release(1, true);
        assert_eq!(released_frames(&mut input), [frame - 1]);
    }
    // 110 comes a tick late: 109, in hand, runs on time; then 110 runs
    // and 111 waits.
    input.release(1, true);
    assert_eq!(released_frames(&mut input), [109]);
    input.commands(111, &[forward(109), forward(110), forward(111)]);
    input.release(1, true);
    assert_eq!(released_frames(&mut input), [110]);
    // A burst to 121: 11 in hand, all but 4 run.
    input.commands(112, &(111..=121).map(forward).collect::<Vec<_>>());
    input.release(1, true);
    assert_eq!(released_frames(&mut input), (111..=117).collect::<Vec<_>>());
    // Four wait; the burst's tick was the first of 20 with more than one
    // waiting, the 20th (frame 140 comes) runs two.
    for frame in 122..=140 {
        input.commands(frame, &[forward(frame)]);
        input.release(1, true);
        let expected: Vec<_> = if frame == 140 {
            vec![frame - 4, frame - 3]
        } else {
            vec![frame - 4]
        };
        assert_eq!(released_frames(&mut input), expected, "frame {frame}");
    }
    // Ticks the clock skipped run a command each.
    input.commands(141, &[forward(141)]);
    input.release(2, true);
    assert_eq!(released_frames(&mut input), [138, 139]);
}

/// The frames after each tick move the client's clock toward a lead of 2:
/// each command frame, the first time it comes, 2 frames ahead of the last
/// tick (the next tick's command and one more in hand before it runs).
/// Faster below, four times as much at 0 or less (the next tick's own came
/// late); slower above, four times as much from 4 on. The latest new frame
/// since the last tick decides, not the buffer: a client 11 frames ahead,
/// as one whose spawn restarted his clock with a stale round trip, is
/// slowed four times as much though the buffer holds what a punctual one's
/// does, and a burst after a stall is sped up by its oldest new frame
/// though its newest is on time. A resend, or a dry tick, keeps the flags.
/// No flags before his first command or without a body.
#[test]
fn the_clock_flags_follow_the_clients_lead() {
    let mut input = InputQueue::default();
    input.release(1, true);
    assert_eq!(input.clock, 0);
    // A datagram with these frames at the tick, then the next tick.
    let mut flags = |tick: u32, frames: std::ops::RangeInclusive<u32>| {
        input.commands(tick, &frames.map(forward).collect::<Vec<_>>());
        input.release(1, true);
        input.work.clear();
        input.clock
    };
    let slower_4 = CLOCK_SLOWER | CLOCK_STRONGER;
    let faster_4 = CLOCK_FASTER | CLOCK_STRONGER;
    // 110 came 10 frames ahead, then 112 11.
    assert_eq!(flags(100, 110..=111), slower_4);
    assert_eq!(flags(101, 111..=112), slower_4);
    // His clock slows: 113 comes 4 ahead, 114 3, a resend changes nothing,
    // 115 comes 2 ahead.
    assert_eq!(flags(109, 112..=113), slower_4);
    assert_eq!(flags(111, 113..=114), CLOCK_SLOWER);
    assert_eq!(flags(112, 113..=114), CLOCK_SLOWER);
    assert_eq!(flags(113, 114..=115), 0);
    // 116 comes 1 ahead; then 117 1 and 118 2 ahead together: 117 decides.
    assert_eq!(flags(115, 115..=116), CLOCK_FASTER);
    assert_eq!(flags(116, 116..=118), CLOCK_FASTER);
    assert_eq!(flags(117, 118..=119), 0);
    // A burst after a stall: 128 is 2 ahead, but 120 came 6 late.
    assert_eq!(flags(126, 119..=128), faster_4);
    // Dry ticks keep them.
    for _ in 0..3 {
        input.release(1, true);
        assert_eq!(input.clock, faster_4);
    }
    input.release(1, false);
    assert_eq!(input.clock, 0);
}

/// A dry tick runs nothing: the body waits for the client's next frame,
/// the ack stays at the last frame run, and the client's clock goes four
/// times as fast (his last datagram came at the tick of its newest frame:
/// no lead, `clock_flags`). The frames that come late run in order, each
/// with its own buttons and click, as the client predicted them.
#[test]
fn a_dry_tick_waits_and_the_late_commands_run_as_the_client_made_them() {
    let fire = |frame| Command {
        buttons: FIRE,
        ..forward(frame)
    };
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(100);
    world.queue_commands(100, &[forward(100)]);
    world.release_input(1);
    world.queue_commands(101, &[forward(100), forward(101)]);
    world.release_input(1);
    assert_eq!(released(&mut world.input), [(100, 0)]);
    world.input.processed = Some(100);
    // Nothing comes for three ticks: 101, in hand, runs; then none. No
    // body: the clock is left alone; with one, it goes four times as fast
    // (lead 0 at 101's datagram).
    world.release_input(1);
    assert_eq!(released(&mut world.input), [(101, 0)]);
    world.input.processed = Some(101);
    world.release_input(1);
    assert!(released(&mut world.input).is_empty());
    assert_eq!((world.input.clock, world.input.dry), (0, 0));
    world.input.release(1, true);
    assert!(released(&mut world.input).is_empty());
    assert_eq!(
        (world.input.clock, world.input.dry),
        (CLOCK_FASTER | CLOCK_STRONGER, 1)
    );
    assert_eq!(world.command_ack(103), 101);
    // 102 was a one-frame tap with its click: it comes with 103 and 104,
    // and runs as it was made, at its own frame.
    let tap = Command {
        buttons: FIRE | SUBFRAME,
        click: Some(lucy_wire::commands::Click {
            subframe: 7,
            yaw: 1,
            pitch: 2,
        }),
        ..forward(102)
    };
    world.queue_commands(104, &[forward(101), tap, forward(103), forward(104)]);
    assert_eq!(world.command_ack(104), 101);
    world.input.release(1, true);
    let [InputWork::Command { command, .. }] = world.input.work.make_contiguous() else {
        panic!("one command");
    };
    assert_eq!(*command, tap);
    assert_eq!(world.input.dry, 0);
    world.input.work.clear();
    world.input.release(1, true);
    assert_eq!(released(&mut world.input), [(103, 0)]);

    // Fire held, then nothing for two ticks: the body waits with it held.
    // The late 107 released it and 108 presses it again: each runs so.
    world.queue_commands(105, &[fire(105)]);
    world.input.release(1, true);
    world.queue_commands(106, &[fire(105), fire(106)]);
    world.input.release(1, true);
    world.input.release(1, true);
    world.input.release(1, true);
    world.input.release(1, true);
    assert_eq!(
        released(&mut world.input),
        [(104, 0), (105, FIRE), (106, FIRE)]
    );
    assert_eq!(world.input.dry, 2);
    world.queue_commands(109, &[fire(106), forward(107), fire(108), fire(109)]);
    world.input.release(1, true);
    world.input.release(1, true);
    assert_eq!(released(&mut world.input), [(107, 0), (108, FIRE)]);
}

/// Past `MAX_WAIT` dry ticks the client's last input runs again for the
/// next frame each tick, `MAX_REPEATS` frames since his last datagram, so
/// his body goes on through a stall (walking with fire held here); later
/// dry ticks run neutral frames, his aim with nothing held, so a silent
/// body neither walks nor fires. The clock asks for four times as fast all
/// along. A client that sends again, though only frames already run, is
/// not silent: the next dry tick holds his newest input, however far
/// behind the frames run it is (a stalling client falls 30 frames and
/// more behind and walks on). When his commands catch up, those of frames
/// run without them are late: a release and a press they had go with the
/// next command run.
#[test]
fn past_the_wait_a_dry_tick_repeats_the_last_input_then_runs_neutral_frames() {
    let fire = |frame| Command {
        buttons: FIRE,
        yaw: 1234,
        pitch: -56,
        ..forward(frame)
    };
    let drain = |input: &mut InputQueue| -> Vec<Command> {
        input
            .work
            .drain(..)
            .filter_map(|work| match work {
                InputWork::Command { command, .. } => Some(command),
                _ => None,
            })
            .collect()
    };
    let mut input = InputQueue::default();
    input.commands(100, &[fire(100)]);
    input.release(1, true);
    input.commands(101, &[fire(100), fire(101)]);
    input.release(1, true);
    input.release(1, true);
    assert_eq!(released(&mut input), [(100, FIRE), (101, FIRE)]);
    // The client goes silent: 4 ticks wait, `MAX_REPEATS` repeat 101's
    // input from 102 on, the next run neutral frames. His clock goes four
    // times as fast: his last datagram had no lead (`clock_flags`).
    for tick in 1..=MAX_WAIT + MAX_REPEATS + 6 {
        input.release(1, true);
        assert_eq!(
            input.clock,
            CLOCK_FASTER | CLOCK_STRONGER,
            "dry tick {tick}"
        );
        let frame = 101 + tick.saturating_sub(MAX_WAIT);
        let expected: Vec<_> = if tick <= MAX_WAIT {
            Vec::new()
        } else if tick <= MAX_WAIT + MAX_REPEATS {
            vec![fire(frame)]
        } else {
            vec![Command {
                frame,
                yaw: 1234,
                pitch: -56,
                ..Command::default()
            }]
        };
        assert_eq!(drain(&mut input), expected, "dry tick {tick}");
    }
    // Ticks the clock skipped run a neutral frame each.
    let last = 109 + MAX_REPEATS;
    input.release(2, true);
    assert_eq!(released(&mut input), [(last - 1, 0), (last, 0)]);
    // The client is back, far behind: his datagram ends at 104 (fire
    // released), more than a held input's horizon before the next frame.
    // The next dry tick holds that input (walking, no fire), not a neutral
    // frame.
    assert!(last + 1 - 104 > HOLD_INPUT_FRAMES);
    input.commands(last + 1, &[fire(102), fire(103), forward(104)]);
    input.release(1, true);
    assert_eq!(
        drain(&mut input),
        [Command {
            frame: last + 1,
            ..forward(104)
        }]
    );
    // Then 102 to `last` + 1, all run (104 released fire, 105 pressed it
    // again): the next dry tick repeats his newest, fire held.
    let mut commands: Vec<_> = (102..=last + 1).map(fire).collect();
    commands[2] = forward(104);
    input.commands(last + 2, &commands);
    input.release(1, true);
    assert_eq!(drain(&mut input), [fire(last + 2)]);
    // He catches up: the next two run as he made them (fire held).
    input.commands(
        last + 3,
        &(last + 2..=last + 4).map(fire).collect::<Vec<_>>(),
    );
    input.release(1, true);
    input.release(1, true);
    assert_eq!(released(&mut input), [(last + 3, FIRE), (last + 4, FIRE)]);
    assert_eq!(input.dry, 0);
    // Silent again for 6 ticks: 4 wait, 2 repeat his fire. His commands
    // then come: the first repeated frame's released fire and the second's
    // pressed it again; the next runs released (the repeats held fire),
    // the one after presses it.
    for _ in 0..6 {
        input.release(1, true);
    }
    assert_eq!(released(&mut input), [(last + 5, FIRE), (last + 6, FIRE)]);
    let mut commands: Vec<_> = (last + 5..=last + 8).map(fire).collect();
    commands[0] = forward(last + 5);
    input.commands(last + 9, &commands);
    input.release(1, true);
    input.release(1, true);
    assert_eq!(released(&mut input), [(last + 7, 0), (last + 8, FIRE)]);
    assert_eq!(input.dry, 0);
}

#[test]
#[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
fn native_world_resumes_a_gap_before_switching_the_body_and_acknowledging_input() {
    let runtime = lucy_testkit::runtime_dir();
    let assets = SceneAssets::load(runtime).unwrap();
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    let owner = 0xa000_0100;
    let viewer = PlayerAppearance {
        entity: owner,
        slot: 0,
        team: 0,
        spawn: 0,
        room: lucy_content::maps::SpawnChoice::First,
        card: &PlayerCard::default(),
    };
    let mut world = WorldDelivery::new(owner).unbuffered();
    let first = FIRST_TICK + 1;
    world.queue_commands(FIRST_TICK, &[forward(first)]);
    assert!(!world.has_input_work());
    assert_eq!(world.command_ack(FIRST_TICK), FIRST_TICK);
    world.start(&scene, &viewer, FIRST_TICK).unwrap();
    world.queue_commands(FIRST_TICK, &[forward(first)]);
    assert_eq!(
        world
            .advance_input(&scene, &viewer, RETAIL_QUANTA, 16, None)
            .unwrap(),
        (1, false)
    );
    assert_eq!(world.command_ack(FIRST_TICK + 2), first);
    world.created.insert(owner);
    world
        .present(
            &scene,
            crate::mode_view::ModeFrame::Full(scene.mode_ui()),
            FIRST_TICK,
        )
        .unwrap();
    let hero = scene.heroes().get(SOLDIER).unwrap();
    world
        .switch(
            &scene,
            &viewer,
            FIRST_TICK,
            RETAIL_QUANTA,
            owner | 1,
            (hero, SkinTheme::default()),
            true,
        )
        .unwrap();
    // The stock Soldier: 76 starts his authored owner script, so the gap
    // below is resumed through his VM before the input is acknowledged.
    assert!(world.body_script.is_some());
    let initial = world.mover.as_ref().unwrap().pose();
    let actual = Command {
        yaw: initial.yaw,
        ..forward(first + 1)
    };
    let gap = Command {
        frame: actual.frame + 64,
        ..actual
    };
    let later = Command {
        frame: gap.frame + 1,
        ..actual
    };
    world.queue_commands(FIRST_TICK + 2, &[actual]);
    assert_eq!(
        world
            .advance_input(&scene, &viewer, RETAIL_QUANTA, 16, None)
            .unwrap(),
        (1, false)
    );
    world.queue_commands(FIRST_TICK + 2, &[actual, gap]);

    let tracer = scene.heroes().find_hero("Tracer").unwrap();
    let switch = Message {
        id: CLIENT_GAME_MESSAGE,
        fields: Fields::from([
            (
                0x78,
                Value::Struct(Fields::from([(0, Value::Unsigned(u64::from(owner)))])),
            ),
            (0x80, Value::Blob(tracer.guid.to_le_bytes().to_vec())),
            (0xa8, Value::Unsigned(PICK_HERO)),
            (0xb0, Value::Signed(3)),
        ]),
    };
    world.queue_game_message(FIRST_TICK + 3, Duration::ZERO, switch);
    world.queue_commands(FIRST_TICK + 3, &[gap, later]);

    for turn in 1..=4 {
        assert_eq!(
            world
                .advance_input(&scene, &viewer, RETAIL_QUANTA, 16, None)
                .unwrap(),
            (16, false)
        );
        assert_eq!(world.body.unwrap().id.entity, owner | 1);
        assert_eq!(
            world.mover.as_ref().unwrap().pose().frame,
            Some(actual.frame + turn * 16)
        );
        assert_eq!(
            world.command_ack(FIRST_TICK + 90),
            if turn == 4 { gap.frame } else { actual.frame }
        );
    }
    let mut synchronous = scene
        .player_spawn_mover(hero.body, viewer.team, viewer.spawn, viewer.room)
        .unwrap();
    for command in [actual, gap] {
        synchronous
            .step(scene.movement_index(), command, 0.016, |_, _| {})
            .unwrap();
    }
    let switched_from = world.mover.as_ref().unwrap().pose();
    assert_eq!(switched_from, synchronous.pose());
    assert_ne!(synchronous.pose().position, initial.position);

    assert_eq!(
        world
            .advance_input(&scene, &viewer, RETAIL_QUANTA, 16, None)
            .unwrap(),
        (2, false)
    );
    assert_eq!(world.body.unwrap().id.entity, owner | 2);
    assert_eq!(world.command_ack(FIRST_TICK + 90), later.frame);
    // The living body's pick changes the hero where he stands, facing the
    // same way (`switch`): Tracer's mover starts at Soldier's last pose.
    let mut synchronous = scene
        .player_mover_at(
            tracer.body,
            viewer.team,
            switched_from.position,
            switched_from.yaw,
        )
        .unwrap();
    synchronous
        .step(scene.movement_index(), later, 0.016, |_, _| {})
        .unwrap();
    assert_eq!(world.mover.as_ref().unwrap().pose(), synchronous.pose());

    world.queue_commands(FIRST_TICK + 3, &[forward(later.frame + 1)]);
    world.clear();
    assert!(!world.has_input_work());
    assert_eq!(world.command_ack(FIRST_TICK + 90), later.frame);
}
use crate::egress::PacketDelivery;

const OWNER: u32 = 0xa000_0100;

fn avatar(suffix: u32, generation: u64) -> BodyId {
    BodyId {
        entity: OWNER | suffix,
        generation,
    }
}

fn body(id: BodyId) -> Body {
    Body {
        id,
        hero: 7,
        // Stream-only fixture, not an asset-backed creation.
        definition: 0,
        birth: Birth::Spawn,
        hero_resource: Some(7),
        filter: crate::scene::body_filter(lucy_script::vm::BodyRole::Hero, 0x80_0000, false),
        skin: SkinTheme::default(),
        team_bit: 0x80_0000,
    }
}

#[test]
fn filter_word_preserves_native_birth_bits_and_composes_current_life() {
    let mut world = WorldDelivery::new(OWNER);
    assert_eq!(world.filter_word(), None);
    let mut current = body(avatar(1, 1));
    // This producer supplied routing, not character kinds or a hero category.
    current.filter = 0x80_0000 | 0x1_0000 | crate::scene::DEAD | crate::scene::SHIELDED;
    world.body = Some(current);
    assert_eq!(world.filter_word(), Some(0x81_0000));
    world.death = Some(BodyDeath {
        body: current.id,
        killer: 0,
        tick: 1,
        died_at: Duration::ZERO,
        due: None,
        revive_at: None,
    });
    assert_eq!(world.filter_word(), Some(0x81_0010));
    world.death = None;
    assert_eq!(world.filter_word(), Some(0x81_0000));
}

fn record(entity: u32, delivery: Delivery) -> Record {
    let operation = match delivery {
        Delivery::CreateBody(_) => {
            Operation::Create(Box::new(lucy_wire::entity::Create::new(1, Vec::new())))
        }
        Delivery::DestroyBody(_) => Operation::Destroy,
        _ => Operation::Update(Vec::new()),
    };
    Record::new(
        EntityUpdate {
            entity,
            operation: Some(operation),
            ..EntityUpdate::default()
        },
        delivery,
    )
}

fn outcome(record: Arc<Record>, arrived: bool) -> DeliveryReport<Arc<Record>> {
    DeliveryReport {
        requeued_reliable: 0,
        packets: vec![PacketDelivery {
            sequence: 0,
            arrived,
            records: vec![record],
        }],
    }
}

fn eligible(world: &WorldDelivery) -> Vec<usize> {
    world.ready().iter().map(|ready| ready.index).collect()
}

struct SyntheticOwner {
    component: Component,
    graphs: Arc<GraphStore>,
    codecs: CodecTable,
    modifiers: MovementModifiers,
    failed: Arc<AtomicBool>,
    health_update: Arc<Mutex<Option<WorldComponent>>>,
}

impl OwnerBodyRuntime for SyntheticOwner {
    fn snapshot(&self) -> Option<&Snapshot> {
        (!self.failed.load(Ordering::Relaxed))
            .then(|| self.component.snapshot())
            .flatten()
    }

    fn encoder(&self) -> SnapshotEncoder<'_> {
        SnapshotEncoder::new(&self.graphs, &self.codecs)
    }

    fn advance(&mut self, command: Command, _mover: &Mover, _step: BodyStep) -> io::Result<()> {
        self.component
            .advance_command(command, &mut EmptyWorld)
            .map_err(invalid)
    }

    fn frame_ms(&self) -> u32 {
        FRAME_MS as u32
    }

    fn take_health_update(&mut self) -> Option<WorldComponent> {
        self.health_update.lock().unwrap().take()
    }

    fn movement_modifiers(&self) -> Option<&MovementModifiers> {
        Some(&self.modifiers)
    }
}

fn synthetic_owner(entity: u32, frame: u32, failed: Arc<AtomicBool>) -> SyntheticOwner {
    let graphs = Arc::new(
        GraphStore::from_json(
            br#"{"version":1,"bodies":{},"missing":[],"graphs":[{
            "index":42,"items":0,"nodes":[],"states":[],"entries":[],"remote":[],
            "sync_vars":[],"containers":{},"unknown_nodes":[],"fields":{},
            "header":{"m_nodesBitCount":4,"m_statesBitCount":4,
                "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}
        }]}"#,
        )
        .unwrap(),
    );
    let component = Component::start(
        Arc::clone(&graphs),
        entity,
        Default::default(),
        vec![Root::new(1, 42)],
        frame,
        &mut EmptyWorld,
        MAX_INIT_WORK,
    )
    .unwrap();
    SyntheticOwner {
        component,
        graphs,
        codecs: CodecTable::from_json(r#"{"classes":{}}"#).unwrap(),
        modifiers: MovementModifiers::default(),
        failed,
        health_update: Arc::default(),
    }
}

fn activate_script(world: &mut WorldDelivery, id: BodyId, hero: u64, failed: Arc<AtomicBool>) {
    let body = Body {
        hero,
        hero_resource: Some(hero),
        ..body(id)
    };
    world.body = Some(body);
    world.bound = None;
    world
        .bodies
        .insert(id.entity, (id.generation, Lifetime::Live));
    world.created.remove(&id.entity);
    let runtime = Box::new(synthetic_owner(id.entity, 100, failed));
    world.body_script = Some(BodyScript::new(body, 100, runtime, world.owner, 0).unwrap());
}

#[test]
fn a_body_graph_places_only_the_named_living_player_or_bot_with_authored_facing() {
    use crate::bots::{BOT_ENTITY, BotCatalog};
    use lucy_script::{player::PlayerWorld, vm::BodyMove};
    use serde_json::json;

    let source = avatar(1, 1);
    let target = BodyId {
        entity: 0xa000_0201,
        generation: 1,
    };
    let position = [12.0, 3.0, -4.0];
    let facing = [1.0, 0.0, 0.0];
    let dynamic = |identifier| {
        json!({
            "$":"STUConfigVarDynamic", "m_identifier":identifier, "m_60DB8F99":true
        })
    };
    let graphs = Arc::new(
        GraphStore::from_json(
            &serde_json::to_vec(&json!({
                "version":1, "bodies":{}, "missing":[], "graphs":[{
                    "index":42, "items":2, "states":[], "entries":[0], "remote":[],
                    "sync_vars":[], "containers":{}, "unknown_nodes":[], "fields":{},
                    "header":{"m_nodesBitCount":4,"m_statesBitCount":4,
                        "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4},
                    "nodes":[
                        {"pos":0,"rid":0,"uid":0,"class":"STUStatescriptEntry",
                            "state":null,"remote":-1,"client_only":false,"server_only":false,
                            "fields":{"m_outPlug":{"$":"Plug","links":[[1,"m_inPlug"]]}}},
                        {"pos":1,"rid":1,"uid":1,"class":"STU_CFCE55DC",
                            "state":null,"remote":-1,"client_only":false,"server_only":false,
                            "fields":{"m_ADEB6E05":true,"m_target":dynamic(536),
                                "m_AF774F7D":dynamic(1189),"m_E3779CD0":dynamic(1190)}}
                    ]
                }]
            }))
            .unwrap(),
        )
        .unwrap(),
    );
    let mut origin = PlayerWorld::new(Arc::clone(&graphs), OWNER, source.entity, 1, 0, 0);
    let component = Component::start(
        graphs,
        source.entity,
        Variables::from([
            (
                536,
                ScriptValue::Array(vec![
                    ScriptValue::Entity(target.entity),
                    ScriptValue::Entity(BOT_ENTITY),
                    ScriptValue::Entity(0),
                ]),
            ),
            (1189, ScriptValue::Vector(position)),
            (1190, ScriptValue::Vector(facing)),
        ]),
        vec![Root::new(1, 42)],
        100,
        &mut origin,
        MAX_INIT_WORK,
    )
    .unwrap();
    assert!(component.snapshot().unwrap().diagnostics.is_empty());
    let moves = origin.take_body_moves();
    assert_eq!(moves.len(), 2);
    assert!(origin.take_body_moves().is_empty());
    assert!(
        moves
            .iter()
            .all(|body_move| body_move.position == position && body_move.facing == Some(facing))
    );

    let contacts = Arc::new(ContactWorld::new(Vec::new()).unwrap());
    let mover = || {
        Mover::new(
            MoverSettings::default(),
            Arc::clone(&contacts),
            [0.0; 3],
            0,
            u16::MAX,
        )
        .unwrap()
    };
    let mut owner = WorldDelivery::new(OWNER);
    owner.started = Some(100);
    owner.body = Some(body(source));
    owner.mover = Some(mover());
    let mut victim = WorldDelivery::new(0xa000_0200);
    victim.started = Some(100);
    victim.body = Some(body(target));
    victim.mover = Some(mover());
    let catalog = BotCatalog::from_json(
        r#"{
        "heroes":{"0x02E000000000016B":{"name":"Bot","body":"0x0400000000001403","health":200}},
        "maps":{"0x0800000000000688":{"hints":{},"spawners":[{
            "hero":"0x02E000000000016B","team":1,"identifier":null,
            "position":[0,0,0],"rotation":[0,0,0,1],"graphs":[]
        }]}}
    }"#,
    )
    .unwrap();
    let mut bots = catalog.make(lucy_content::maps::PRACTICE_RANGE_MAP, |_| {
        MoverSettings::default()
    });
    for body_move in &moves {
        assert!(!owner.apply_body_move(body_move));
        if body_move.body == target.entity {
            assert!(victim.apply_body_move(body_move));
        } else {
            assert!(!victim.apply_body_move(body_move));
            assert!(bots[0].move_body(body_move, 100, || Some(mover())));
        }
    }
    assert_eq!(owner.mover.as_ref().unwrap().pose().position, [0.0; 3]);
    assert_eq!(victim.mover.as_ref().unwrap().pose().position, position);
    assert_eq!(victim.mover.as_ref().unwrap().pose().yaw, 16384);
    assert_eq!(victim.teleported.unwrap().discontinuity, 1);
    assert_eq!(bots[0].movement(100).position, position);
    assert_eq!(bots[0].movement(100).yaw, 16384);
    assert_eq!(bots[0].movement(100).discontinuity, 1);

    // A placement without a facing keeps the target's heading.
    let without_facing = BodyMove {
        body: target.entity,
        position: [1.0, 2.0, 3.0],
        facing: None,
    };
    assert!(victim.apply_body_move(&without_facing));
    assert_eq!(victim.mover.as_ref().unwrap().pose().yaw, 16384);
    assert!(!victim.apply_body_move(&BodyMove {
        body: 0,
        ..without_facing
    }));
    victim.body = Some(body(BodyId {
        entity: target.entity + 1,
        generation: 2,
    }));
    assert!(!victim.apply_body_move(&without_facing));
    victim.body = Some(body(target));
    victim.death = Some(BodyDeath {
        body: target,
        killer: 0,
        tick: 100,
        died_at: Duration::ZERO,
        due: None,
        revive_at: None,
    });
    assert!(!victim.apply_body_move(&without_facing));

    let bot_move = BodyMove {
        body: BOT_ENTITY,
        ..without_facing
    };
    assert!(bots[0].move_body(&bot_move, 100, || None));
    assert_eq!(bots[0].movement(100).yaw, 16384);
    assert_eq!(bots[0].movement(100).discontinuity, 2);
    bots[0].dead = true;
    assert!(!bots[0].move_body(&bot_move, 100, || Some(mover())));
    bots[0].dead = false;
    bots[0].entity += 1;
    assert!(!bots[0].move_body(&bot_move, 100, || Some(mover())));
}

fn transmit(
    world: &mut WorldDelivery,
    egress: &mut GameEgress<Arc<Record>>,
    tick: u32,
    sequence: u32,
) -> (Vec<u8>, SentFrame) {
    let mut bytes = Vec::new();
    let sent = world
        .send_frame(tick, Vec::new(), false, None, egress, |payload| {
            bytes = payload;
            Ok::<_, ()>(sequence)
        })
        .unwrap();
    (bytes, sent)
}

fn transport_outcome(
    world: &mut WorldDelivery,
    egress: &mut GameEgress<Arc<Record>>,
    sequence: u32,
    arrived: bool,
) {
    world.acknowledge(
        egress.acknowledge(sequence + 1, u64::from(arrived)),
        Duration::ZERO,
    );
}

#[test]
fn projectile_retirement_retries_destroys_and_ignores_stale_confirmations() {
    use lucy_script::vm::ShotEvent;

    const DEFINITION: u64 = 0x0400_0000_0000_072c;
    let id = avatar(1, 1);
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(100);
    activate_script(&mut world, id, SOLDIER, Arc::default());
    let leases = ProjectileLeases::new(0, 100, [(DEFINITION, 1)]).unwrap();
    let alias = leases.entity(DEFINITION, 101, 0).unwrap();
    let mut projectiles = OwnerProjectiles::new(id.entity, leases);
    let token = projectiles
        .admit(
            ShotEvent {
                entity: id.entity,
                creator: id.entity,
                instance: 1,
                graph: 42,
                raw_state: 0,
                frame: 101,
                time_ms: 101 * FRAME_MS,
                activation: 1,
                activation_ms: 101 * FRAME_MS,
                ordinal: 0,
                spread: None,
            },
            DEFINITION,
            125,
        )
        .unwrap();
    let confirmation = projectiles.advance(133);
    world.body_script.as_mut().unwrap().projectiles = Some(projectiles);
    world.queue_projectiles(id, confirmation).unwrap();
    let old = Arc::clone(&world.queued[0]);
    assert!(
        matches!(old.delivery, Delivery::ProjectileConfirm { id: source, token: key }
            if source == id && key == token)
    );
    assert!(eligible(&world).is_empty());
    world.created.insert(id.entity);
    world.bound = Some(id);
    assert_eq!(eligible(&world), [0]);
    world.sent(&[0]);

    world.cancel_body_script();
    assert_eq!(
        world.projectile_events,
        [(
            id,
            ProjectileEvent::Ended {
                token,
                index: 0,
                explode: false,
                drain: false
            }
        )]
    );
    activate_script(&mut world, avatar(2, 2), SOLDIER, Arc::default());
    world.acknowledge(outcome(old, false), Duration::ZERO);
    let destroy = Arc::clone(&world.queued[0]);
    assert_eq!(world.queued.len(), 1);
    assert_eq!(destroy.update.entity, alias);
    assert!(destroy.update.ch2.is_none());
    assert!(matches!(destroy.update.operation, Some(Operation::Destroy)));
    world.sent(&[0]);
    world.acknowledge(outcome(Arc::clone(&destroy), false), Duration::ZERO);
    assert_eq!(world.queued.len(), 1);
    world.sent(&[0]);
    world.acknowledge(outcome(destroy, true), Duration::ZERO);
    assert!(world.queued.is_empty());
    assert!(world.projectile_destroys.is_empty());
}

#[test]
fn expiry_children_outlive_parent_aliases_without_duplicating_the_shot() {
    use lucy_script::vm::ShotEvent;
    use lucy_script::weapons::{ExpiryVolley, ProjectileBallistics};

    const DEFINITION: u64 = 0x0400_0000_0000_0295;
    let id = avatar(1, 1);
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(100);
    activate_script(&mut world, id, SOLDIER, Arc::default());
    let leases = ProjectileLeases::new(0, 100, [(DEFINITION, 1)]).unwrap();
    let canonical = leases.entity(DEFINITION, 101, 0).unwrap();
    let alias = leases.entity(DEFINITION, 102, 0).unwrap();
    let shell = ProjectileBallistics {
        speed: 60.0,
        lifetime: 0.15,
        range: Some(100.0),
        definition: Some(DEFINITION),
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
    let child = ProjectileBallistics {
        speed: 80.0,
        lifetime: 5.0,
        definition: Some(0x0400_0000_0000_029a),
        ..shell.clone()
    };
    let shot = ShotEvent {
        entity: id.entity,
        creator: id.entity,
        instance: 1,
        graph: 42,
        raw_state: 0,
        frame: 101,
        time_ms: 101 * FRAME_MS,
        activation: 1,
        activation_ms: 101 * FRAME_MS,
        ordinal: 0,
        spread: None,
    };
    let projectile = || PosedProjectile {
        shot,
        ballistics: shell.clone(),
        origin: [0.0, 1.0, 0.0],
        direction: [0.0, 0.0, 1.0],
        leased: true,
        server_shown: false,
        spawn: None,
        field: false,
        feet: [0.0; 3],
        volleys: 1,
        projectiles: 1,
        pellets: vec![[0.0, 0.0, 1.0]],
        lift: 0.0,
        expiry_volley: Some((
            canonical,
            Box::new(ExpiryVolley {
                ballistics: child.clone(),
                count: 25,
                rings: None,
                fan: None,
                lift: 0.0,
                cone: 0.0,
                aim: [[180.0; 2], [0.0; 2], [0.0; 2], [0.0; 2]],
                inherit_velocity: [0.0; 2],
            }),
        )),
    };
    let script = world.body_script.as_mut().unwrap();
    script.projectiles = Some(OwnerProjectiles::new(id.entity, leases));
    script.launch_projectile(projectile());
    script.launch_projectile(projectile());
    assert_eq!(
        script.flights.len(),
        1,
        "the same predicted shot is admitted once"
    );
    let token = script.flights[0].token.unwrap();
    let projectiles = script.projectiles.as_mut().unwrap();
    projectiles.owner_sent(
        1,
        102,
        |_, _| Some((shot.activation, shot.activation_ms)),
        |_, _| true,
    );
    projectiles.owner_arrival(1, true);
    for tick in 101..=111 {
        world
            .advance_projectiles(tick, |body, _, flight, _| {
                assert_eq!(body, id.entity);
                flight
                    .advance(tick, &[], |_, _| true, |_, _, _, _, _| Ok(None))
                    .map(|step| step.end)
                    .map_err(io::Error::other)
            })
            .unwrap();
        if tick == 101 {
            // A release can destroy an alias only after its confirmation
            // arrived. Acknowledge both creates, not merely the owner frame.
            let projectiles = world
                .body_script
                .as_mut()
                .unwrap()
                .projectiles
                .as_mut()
                .unwrap();
            projectiles.create_arrived(token, canonical);
            projectiles.create_arrived(token, alias);
        }
        // Native creation consumes a deadline frame: expiry109, then the
        // one-frame-later alias110. Neither alias owns the child flights.
        if tick < 109 {
            assert!(!world.projectile_destroys.contains_key(&canonical));
        } else {
            assert!(world.projectile_destroys.contains_key(&canonical));
        }
        if tick < 110 {
            assert!(!world.projectile_destroys.contains_key(&alias));
        } else {
            assert!(world.projectile_destroys.contains_key(&alias));
        }
    }
    let script = world.body_script.as_ref().unwrap();
    assert_eq!(
        script.flights.len(),
        25,
        "the two aliases do not emit two bursts"
    );
    assert!(script.flights.iter().all(|physical| {
        physical.token.is_none() && physical.flight.definition() == Some(0x0400_0000_0000_029a)
    }));
    // The canonical shell ends at109 (native birth-frame deadline), its
    // +1-frame alias at110. All25 children still fly after both.
    assert!(world.projectile_destroys.contains_key(&canonical));
    assert!(world.projectile_destroys.contains_key(&alias));
}

#[test]
fn tracked_pellets_each_keep_their_explosion_without_duplicating_damage_or_auras() {
    use crate::hitscan::TargetPose;
    use lucy_script::vm::ShotEvent;
    use lucy_script::weapons::{Blast, DamageTags, HitDefinition, Knockback, ProjectileBallistics};

    let id = avatar(1, 1);
    let mut world = WorldDelivery::new(OWNER);
    activate_script(&mut world, id, SOLDIER, Arc::default());
    let script = world.body_script.as_mut().unwrap();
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
    script.launch_projectile(PosedProjectile {
        shot: ShotEvent {
            entity: id.entity,
            creator: id.entity,
            instance: 1,
            graph: 42,
            raw_state: 0,
            frame: 1000,
            time_ms: 1000 * FRAME_MS,
            activation: 1,
            activation_ms: 1000 * FRAME_MS,
            ordinal: 0,
            spread: None,
        },
        ballistics: ProjectileBallistics {
            speed: 50.0,
            lifetime: 2.0,
            range: None,
            definition: Some(0x0400_0000_0000_072c),
            direct: Some(hit(40.0)),
            blast: Some(Blast {
                hit: hit(80.0),
                on_expiry: false,
                rings: vec![(3.0, 1.0)],
                self_damage: 0.5,
                aura: Some(0x0530_0000_0000_0001),
                sight: None,
                self_knockback: 1.0,
                knockback: Some(Knockback {
                    away: 4.0,
                    upward: 6.0,
                    lift: 0.0,
                    away_rings: vec![(3.0, 1.0)],
                    upward_rings: vec![(3.0, 1.0)],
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
        },
        origin: [0.0, 1.0, 0.0],
        direction: [0.0, 0.0, 1.0],
        leased: false,
        server_shown: true,
        spawn: None,
        field: false,
        feet: [0.0; 3],
        volleys: 1,
        projectiles: 2,
        pellets: vec![[0.0, 0.0, 1.0]; 2],
        lift: 0.0,
        expiry_volley: None,
    });
    // Two real tracked flights replace two anonymous pellets and an aim proxy.
    assert_eq!(script.flights.len(), 2);
    let target = TargetPose {
        feet: [0.0, 0.0, 1.0],
        height: 2.0,
        radius: 0.5,
        eye: 1.55,
        yaw: 0.0,
        shapes: None,
    };
    let targets = [crate::hitscan::ActorTarget {
        entity: OWNER | 2,
        pose: target,
        relation: crate::hitscan::TargetRelation::Enemy,
    }];
    let no_wall = |_, _, _, _, _| Ok(None);
    let mut tracked = 0;
    let mut damage = 0.0;
    for (index, physical) in script.flights.iter_mut().enumerate() {
        assert!(physical.token.is_some());
        assert_eq!(physical.index, index as u8);
        tracked += 1;
        let flight = &mut physical.flight;
        let step = flight
            .advance(1000, &targets, |_, _| true, no_wall)
            .unwrap();
        assert!(step.end.as_ref().unwrap().exploded);
        assert_eq!(step.impacts.len(), 1);
        assert_eq!(step.impacts[0].damage, 40.0);
        damage += step.impacts[0].damage;
        assert_eq!(
            flight.blast_aura(&targets[0].pose, no_wall).unwrap(),
            Some(0x0530_0000_0000_0001)
        );
        assert!(
            flight
                .blast_push(&targets[0].pose, no_wall)
                .unwrap()
                .is_some()
        );
    }
    assert_eq!(tracked, 2);
    assert_eq!(damage, 80.0);
}

/// A controller frame too big for a datagram (a Workshop match's, with
/// its rules' player variables) goes in parts, each small enough for one;
/// a lost part alone goes again, the frame counts as arrived once every
/// part did, and the controller's next frame waits for that.
#[test]
fn a_controller_frame_bigger_than_a_datagram_goes_in_parts() {
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(100);
    let graphs = lucy_script::graph::GraphStore::from_json(
        br#"{"version":1,"graphs":[],"bodies":{},"missing":[]}"#,
    )
    .unwrap();
    let snapshot = lucy_script::vm::initialize(
        &graphs,
        OWNER,
        Default::default(),
        Vec::new(),
        &mut lucy_script::vm::EmptyWorld,
        lucy_script::vm::MAX_INIT_WORK,
    )
    .unwrap();
    let codecs = lucy_script::codecs::CodecTable::client();
    let projected = lucy_script::snapshot::SnapshotEncoder::new(&graphs, &codecs)
        .project(&snapshot, lucy_script::snapshot::View::Owner)
        .unwrap();
    let mut payload = lucy_core::bits::BitWriter::new();
    for byte in 0..3000u32 {
        payload.bits(u64::from(byte % 251), 8).unwrap();
    }
    let chunk = world.controller.full(&payload, projected.clone()).unwrap();
    world.push(Record::script(chunk, false));
    let records: Vec<Arc<Record>> = world.queued.clone();
    assert_eq!(records.len(), 3);
    for record in &records {
        let bytes = record.update.chunk.as_ref().unwrap().as_bytes().len();
        assert!(bytes <= parts::MAX_CHUNK_BYTES, "a part of {bytes} bytes");
    }
    assert_eq!(eligible(&world), [0, 1, 2]);
    world.sent(&[0, 1, 2]);
    let mut next = lucy_core::bits::BitWriter::new();
    next.bits(1, 8).unwrap();
    let next = world.controller.full(&next, projected.clone()).unwrap();
    world.push(Record::script(next, false));
    assert!(eligible(&world).is_empty(), "the next frame waits");

    world.acknowledge(outcome(Arc::clone(&records[0]), true), Duration::ZERO);
    world.acknowledge(outcome(Arc::clone(&records[1]), false), Duration::ZERO);
    world.acknowledge(outcome(Arc::clone(&records[2]), true), Duration::ZERO);
    assert!(
        Arc::ptr_eq(&world.queued[0], &records[1]),
        "the lost part goes again"
    );
    assert_eq!(eligible(&world), [0]);
    world.sent(&[0]);
    world.acknowledge(outcome(Arc::clone(&records[1]), true), Duration::ZERO);
    // The first frame arrived: the next may go.
    assert!(!world.controller.arrived(1).advanced);
    assert_eq!(eligible(&world), [0]);

    // Lose the complete owner bootstrap before any ACK, not just one part.
    // It must remain a full-frame retry: there is no sparse base yet.
    let mut fresh = WorldDelivery::new(OWNER);
    fresh.started = Some(100);
    let encoder = lucy_script::snapshot::SnapshotEncoder::new(&graphs, &codecs);
    let mut owner = projected;
    owner.set_entity_variables([
        (13161, Some(ScriptValue::Asset(0x02e0_0000_0000_006e))),
        (7, Some(ScriptValue::Bool(false))),
    ]);
    let bootstrap = encoder
        .queue_owner_full(&mut fresh.controller, &owner, 100, 16)
        .unwrap();
    fresh.push(Record::script(bootstrap, false));
    let bootstrap = Arc::clone(&fresh.queued[0]);
    fresh.sent(&[0]);
    fresh.acknowledge(outcome(Arc::clone(&bootstrap), false), Duration::ZERO);
    assert!(fresh.controller.base().is_none());
    assert_eq!(eligible(&fresh), [0]);
    assert!(Arc::ptr_eq(&fresh.queued[0], &bootstrap));
    fresh.sent(&[0]);
    fresh.acknowledge(outcome(bootstrap, true), Duration::ZERO);
    assert!(fresh.controller.base().is_some());

    // A lost sparse UI change is rebuilt cumulatively from the ACKed base,
    // rather than becoming a full-list replacement or disappearing.
    owner.set_entity_variable(7, Some(ScriptValue::Bool(true)));
    let delta = encoder
        .queue_delta(
            &mut fresh.controller,
            &owner,
            DeltaKind::Correction(101),
            16,
        )
        .unwrap()
        .unwrap();
    fresh.push(Record::script(delta, false));
    let delta = Arc::clone(&fresh.queued[0]);
    fresh.sent(&[0]);
    fresh.acknowledge(outcome(Arc::clone(&delta), false), Duration::ZERO);
    assert!(fresh.queued.is_empty());
    let replacement = encoder
        .queue_delta(
            &mut fresh.controller,
            &owner,
            DeltaKind::Correction(102),
            16,
        )
        .unwrap()
        .unwrap();
    let last = replacement.last;
    fresh.push(Record::script(replacement, false));
    assert!(!fresh.current(&delta));
    assert_eq!(eligible(&fresh), [0]);
    let replacement = Arc::clone(&fresh.queued[0]);
    fresh.sent(&[0]);
    fresh.acknowledge(outcome(replacement, true), Duration::ZERO);
    assert_eq!(fresh.controller.base().unwrap().0, last);
    assert!(
        encoder
            .queue_delta(
                &mut fresh.controller,
                &owner,
                DeltaKind::Correction(103),
                16
            )
            .unwrap()
            .is_none()
    );

    // A new controller lifetime/layout starts full again without resetting
    // either wire clock to zero or accepting the old lifetime's records.
    let frame = fresh.controller.command_frame();
    fresh.controller.reset_owner();
    assert!(fresh.controller.base().is_none());
    assert_eq!(fresh.controller.command_frame(), frame);
    let restarted = encoder
        .queue_owner_full(&mut fresh.controller, &owner, frame, 16)
        .unwrap();
    assert_eq!(restarted.last, last + 1);
    assert_eq!(fresh.controller.command_frame(), frame + 1);
    assert!(fresh.controller.retry(restarted.last));
    assert!(!fresh.current(&delta));
}

#[test]
fn owner_health_waits_for_creation_and_discards_superseded_lifetimes() {
    use lucy_script::vitals::health;
    use lucy_wire::entity::{ARMOUR_POOL, POOLS, pool, pool_component};

    let id = avatar(1, 1);
    // Every cumulative health revision carries its life filter too: losing
    // the first revived-health packet must not strand the body as DEAD.
    let alive = filter_component(body_filter(
        lucy_script::vm::BodyRole::Hero,
        body(id).team_bit,
        false,
    ));
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(100);
    world.body = Some(body(id));
    world
        .bodies
        .insert(id.entity, (id.generation, Lifetime::Live));
    let runtime = synthetic_owner(id.entity, 100, Arc::default());
    let pending = Arc::clone(&runtime.health_update);
    world.body_script =
        Some(BodyScript::new(body(id), 100, Box::new(runtime), world.owner, 0).unwrap());
    world.push(record(id.entity, Delivery::CreateBody(id)));

    let mut egress = GameEgress::default();
    let first = health(160.0, 200.0, 50.0, 0.0);
    *pending.lock().unwrap() = Some(first.clone());
    let sent = world
        .send_frame(100, Vec::new(), false, None, &mut egress, |_| {
            Ok::<_, ()>(0)
        })
        .unwrap();
    assert_eq!(sent.records, [RecordSource::Queued(0)]);
    assert!(world.health_pending(id.entity));
    assert!(world.ready().is_empty());
    transport_outcome(&mut world, &mut egress, 0, true);

    let old = world.ready()[0].tracked();
    assert_eq!(
        old.update.operation,
        Some(Operation::Update(vec![first, alive.clone()]))
    );
    world.sent(&[0]);
    let latest = pool_component([
        (0, pool(1, 0, 200.0, 120.0)),
        (ARMOUR_POOL * POOLS, [0; 20]),
    ]);
    *pending.lock().unwrap() = Some(latest.clone());
    let rejected = world.send_frame(101, Vec::new(), false, None, &mut egress, |_| {
        Err::<u32, _>(())
    });
    assert!(matches!(rejected, Err(SendError::Transport(()))));
    world.acknowledge(outcome(Arc::clone(&old), false), Duration::ZERO);
    world.acknowledge(outcome(old, true), Duration::ZERO);
    assert!(world.health_pending(id.entity));
    let mut updates = world
        .ready()
        .into_iter()
        .filter(|item| matches!(item.record.delivery, Delivery::Health { .. }));
    let ready = updates.next().expect("latest health revision");
    assert!(updates.next().is_none());
    let latest_record = ready.tracked();
    assert_eq!(
        latest_record.update.operation,
        Some(Operation::Update(vec![latest, alive]))
    );

    world.sent(&[ready.index]);
    world.body = Some(body(avatar(2, 2)));
    world.cancel_body_script();
    world.retire_body(id);
    world.remove_stale();
    world.queue_health(latest_record.update.clone());
    world.acknowledge(outcome(latest_record, false), Duration::ZERO);
    assert!(!world.health_pending(id.entity));
    assert!(!world.identity_ready(id.entity));
    let [destroy] = world.queued.as_slice() else {
        panic!("expected only the retired body's destroy record");
    };
    assert!(matches!(destroy.delivery, Delivery::DestroyBody(retired) if retired == id));
}

/// D.Va's pilot is set aside for her mech before her full frame leaves. Its
/// datagram still gives the client the frame it takes as hers, so her first
/// owner delta waits for a command past it: the client would read past an
/// earlier one and never begin her states (`0x7FF78991E050`).
#[test]
fn a_body_set_aside_waits_past_the_datagram_of_its_full_frame() {
    let mut world = WorldDelivery::new(OWNER);
    let (pilot, mech) = (avatar(1, 1), avatar(2, 2));
    world.started = Some(100);
    activate_script(&mut world, pilot, 7, Arc::default());
    world.push(record(pilot.entity, Delivery::CreateBody(pilot)));
    let mut egress = GameEgress::default();
    transmit(&mut world, &mut egress, 100, 0);
    transport_outcome(&mut world, &mut egress, 0, true);
    let mut stored = StoredBody::default();
    stored.body = world.body.take();
    stored.script = world.body_script.take();
    world.retained.insert(pilot.entity, stored);
    activate_script(&mut world, mech, 7, Arc::default());

    let (_, sent) = transmit(&mut world, &mut egress, 101, 1);
    assert_eq!(sent.records, [RecordSource::Queued(0)]);
    transport_outcome(&mut world, &mut egress, 1, true);
    let stream = &world.script_for(pilot).unwrap().stream;
    assert_eq!(stream.base().unwrap().0, 1);
    assert_eq!(stream.owner_kind(101, false, false), Ok(None));
    assert_eq!(
        stream.owner_kind(102, false, false),
        Ok(Some(DeltaKind::InitialOwner(102)))
    );
}

#[test]
fn body_script_retries_frozen_initial_frames_and_ignores_old_generation_reports() {
    let mut world = WorldDelivery::new(OWNER);
    let id = avatar(1, 1);
    world.started = Some(100);
    activate_script(&mut world, id, 7, Arc::default());
    world.push(record(id.entity, Delivery::CreateBody(id)));
    let mut egress = GameEgress::default();
    // The script record a datagram carried: its chunk (first, span), the
    // owner frame's `lead | H | C` bits (2: the initial owner delta) and its
    // CmFD.
    let owner_frame = |report: &DeliveryReport<Arc<Record>>| {
        let records: Vec<_> = report
            .packets
            .iter()
            .flat_map(|packet| &packet.records)
            .collect();
        let [record] = records.as_slice() else {
            panic!("expected only the script record");
        };
        let chunk = record.update.chunk.as_ref().unwrap();
        let mut bits = BitReader::new(chunk.as_bytes());
        let first = bits.w_u32().unwrap();
        let span = bits.w_var().unwrap();
        assert!(!bits.bit().unwrap());
        bits.w_var().unwrap();
        (first, span, bits.bits(3).unwrap(), bits.w_var().unwrap())
    };
    assert_eq!(
        transmit(&mut world, &mut egress, 100, 0).1.records,
        [RecordSource::Queued(0)]
    );
    assert!(
        transmit(&mut world, &mut egress, 100, 1)
            .1
            .records
            .is_empty()
    );
    transport_outcome(&mut world, &mut egress, 0, true);
    let (h0, sent) = transmit(&mut world, &mut egress, 101, 2);
    assert_eq!(sent.records, [RecordSource::Queued(0)]);
    transport_outcome(&mut world, &mut egress, 2, false);
    assert_eq!(transmit(&mut world, &mut egress, 101, 3).0, h0);
    transport_outcome(&mut world, &mut egress, 3, true);
    assert_eq!(
        world.body_script.as_ref().unwrap().stream.base().unwrap().0,
        1
    );

    let blocked = transmit(&mut world, &mut egress, 101, 4).1;
    assert!(blocked.records.is_empty());
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let rays = TriangleIndex::new([]).unwrap();
    let advance = |world: &mut WorldDelivery, mover: &mut Mover, frame| {
        mover
            .step(&rays, forward(frame), 0.016, |mover, command| {
                world
                    .body_script
                    .as_mut()
                    .unwrap()
                    .advance(mover, command, BodyStep::Posed, None)
                    .unwrap();
            })
            .unwrap();
    };
    // The full frame came in datagrams of frame 101, which the client takes
    // as the body's command frame: the initial owner delta waits for a
    // command past it (`BodyStream::full_sent`).
    advance(&mut world, &mut mover, 101);
    assert!(
        transmit(&mut world, &mut egress, 101, 5)
            .1
            .records
            .is_empty()
    );
    let stream = &world.body_script.as_ref().unwrap().stream;
    assert_eq!(stream.pending().count(), 0);
    advance(&mut world, &mut mover, 102);
    assert!(
        transmit(&mut world, &mut egress, 102, 6)
            .1
            .records
            .is_empty()
    );
    advance(&mut world, &mut mover, 103);
    assert!(
        transmit(&mut world, &mut egress, 103, 7)
            .1
            .records
            .is_empty()
    );
    let stream = &world.body_script.as_ref().unwrap().stream;
    assert_eq!(
        stream.pending().map(|(last, ..)| last).collect::<Vec<_>>(),
        [3]
    );
    assert_eq!(stream.command_frame(), 103);

    world.push(record(OWNER, Delivery::Possession(id)));
    assert_eq!(
        transmit(&mut world, &mut egress, 103, 8).1.records,
        [RecordSource::Queued(0)]
    );
    transport_outcome(&mut world, &mut egress, 8, true);
    let (c0, sent) = transmit(&mut world, &mut egress, 104, 9);
    assert_eq!(sent.records, [RecordSource::Queued(0)]);
    advance(&mut world, &mut mover, 119);
    assert!(
        transmit(&mut world, &mut egress, 104, 10)
            .1
            .records
            .is_empty()
    );
    transport_outcome(&mut world, &mut egress, 9, false);
    assert_eq!(transmit(&mut world, &mut egress, 104, 11).0, c0);
    // Nothing more goes while the initial owner delta is retried; this
    // synthetic body never changes, so no correction would follow it either
    // (`SnapshotEncoder::queue_delta`).
    advance(&mut world, &mut mover, 120);
    assert!(
        transmit(&mut world, &mut egress, 120, 12)
            .1
            .records
            .is_empty()
    );
    world.cancel_body_script();
    let reused = avatar(1, 257);
    activate_script(&mut world, reused, 7, Arc::default());
    // c0, the initial owner delta at command 103: chunks 2 to 3, the
    // pending frame above (it replaced the unsent one at 102). It arrives
    // after the body's script was replaced: the new stream ignores it.
    let arrived = egress.acknowledge(12, 1);
    assert_eq!(owner_frame(&arrived), (2, 1, 2, 103));
    world.acknowledge(arrived, Duration::ZERO);
    assert_eq!(world.body_script.as_ref().unwrap().stream.last(), 0);
    assert!(world.queued.is_empty());
}

/// The owner delta of the client's own body goes first in its datagram: a
/// queue the datagram can't take whole (here more records than it holds)
/// leaves other records for the next tick, not the command frame his
/// prediction is checked at (`WorldDelivery::ready`).
#[test]
fn the_owner_delta_goes_ahead_of_a_crowded_queue() {
    let mut world = WorldDelivery::new(OWNER);
    let id = avatar(1, 1);
    world.started = Some(100);
    activate_script(&mut world, id, 7, Arc::default());
    world.push(record(id.entity, Delivery::CreateBody(id)));
    world.push(record(OWNER, Delivery::Possession(id)));
    let mut egress = GameEgress::default();
    assert_eq!(transmit(&mut world, &mut egress, 100, 0).1.records.len(), 2);
    transport_outcome(&mut world, &mut egress, 0, true);
    // The full frame, in a datagram of frame 101.
    assert_eq!(
        transmit(&mut world, &mut egress, 101, 1).1.records,
        [RecordSource::Queued(0)]
    );
    transport_outcome(&mut world, &mut egress, 1, true);
    let mut mover = Mover::new(
        MoverSettings::default(),
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let rays = TriangleIndex::new([]).unwrap();
    mover
        .step(&rays, forward(102), 0.016, |mover, command| {
            world
                .body_script
                .as_mut()
                .unwrap()
                .advance(mover, command, BodyStep::Posed, None)
                .unwrap();
        })
        .unwrap();
    for i in 0..MAX_ENTITY_RECORDS {
        world.push(Record::baseline(EntityUpdate {
            entity: 0x8000_0100 + i as u32,
            operation: Some(Operation::Destroy),
            ..EntityUpdate::default()
        }));
    }
    // The delta after command 102, queued behind them, goes first.
    let sent = transmit(&mut world, &mut egress, 102, 2).1;
    assert_eq!(sent.records.len(), MAX_ENTITY_RECORDS);
    let carried = egress.acknowledge(3, 1);
    assert!(matches!(
        carried.packets[0].records[0].delivery,
        Delivery::BodyScript { delta: true, .. }
    ));
    let [left] = world.queued.as_slice() else {
        panic!("one record left");
    };
    assert_eq!(
        left.update.entity,
        0x8000_0100 + MAX_ENTITY_RECORDS as u32 - 1
    );
}

fn read_ack(payload: &[u8]) -> u32 {
    let mut bits = BitReader::new(payload);
    bits.var_a().unwrap();
    assert!(!bits.bit().unwrap());
    bits.var_a().unwrap()
}

#[test]
fn own_projectile_impulse_waits_for_native_posed_command_boundary() {
    let mut world = WorldDelivery::new(OWNER);
    let id = avatar(1, 1);
    activate_script(
        &mut world,
        id,
        0x02e0_0000_0000_0008,
        Arc::new(AtomicBool::new(false)),
    );
    let settings = MoverSettings {
        gravity_scale: 0.0,
        decel_ground_base: 0.0,
        decel_ground_per_speed: 0.0,
        decel_air_base: 0.0,
        decel_air_per_speed: 0.0,
        ..MoverSettings::default()
    };
    let mut mover = Mover::new(
        settings,
        Arc::new(ContactWorld::new(Vec::new()).unwrap()),
        [0.0; 3],
        0,
        0x18,
    )
    .unwrap();
    let rays = TriangleIndex::new([]).unwrap();
    let command = |frame| Command {
        frame,
        ..Command::default()
    };
    mover
        .step_pose_to(&rays, command(4678), 0.016, None)
        .unwrap();
    world.mover = Some(mover);
    let mut flight = ProjectileFlight::new(
        lucy_script::weapons::ProjectileBallistics {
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
        },
        [0.0; 3],
        [0.0, 0.0, 1.0],
        None,
    )
    .unwrap();
    flight.set_owner_frame(4677);
    world
        .body_script
        .as_mut()
        .unwrap()
        .flights
        .push(PhysicalProjectile {
            token: None,
            shot: lucy_script::vm::ShotEvent {
                entity: id.entity,
                creator: id.entity,
                instance: 1,
                graph: 42,
                raw_state: 0,
                frame: 4677,
                time_ms: 4677 * 16,
                activation: 0,
                activation_ms: 4677 * 16,
                ordinal: 0,
                spread: None,
            },
            index: 0,
            entity: None,
            flight,
        });
    let mut hit_callbacks = 0;
    world
        .advance_projectiles(4681, |source, identity, flight, _| {
            assert_eq!(source, id.entity);
            assert!(identity.is_none());
            hit_callbacks += 1;
            // Room dispatch begins at4680, independently of shot4677.
            // Two physical steps imply owner impact4679, not room4681.
            for tick in [4680, 4681] {
                flight
                    .advance(tick, &[], |_, _| true, |_, _, _, _, _| Ok(None))
                    .map_err(io::Error::other)?;
            }
            assert_eq!(flight.owner_impact_frame(), Some(4679));
            Ok(Some(FlightEnd {
                point: [0.0; 3],
                exploded: true,
                travelled: 0.022586,
                knockback: Some([0.0, 5.0, -20.0]),
            }))
        })
        .unwrap();
    assert_eq!(hit_callbacks, 1, "the room-clock hit is not postponed");
    let mover = world.mover.as_mut().unwrap();
    mover
        .step_pose_to(&rays, command(4679), 0.016, None)
        .unwrap();
    assert_eq!(mover.pose().velocity, [0.0; 3]);
    // Native queue4679 is consumed by command4680, not by4679. With
    // gravity/friction disabled the captured impulse is exact, once.
    for frame in [4680, 4681] {
        mover
            .step_pose_to(&rays, command(frame), 0.016, None)
            .unwrap();
        assert_eq!(mover.pose().velocity, [0.0, 5.0, -20.0]);
    }
}

#[test]
fn owner_correction_respects_create_budget_and_failed_transport() {
    owner_correction_for_hero(SOLDIER);
}

fn owner_correction_for_hero(hero: u64) {
    let mut world = WorldDelivery::new(OWNER);
    let id = avatar(1, 1);
    world.started = Some(100);
    let failed = Arc::new(AtomicBool::new(false));
    activate_script(&mut world, id, hero, Arc::clone(&failed));
    world.input.processed = Some(125);
    let history = world
        .body_script
        .as_mut()
        .unwrap()
        .corrections
        .as_mut()
        .unwrap();
    history.record(Movement {
        frame: Some(100),
        ..Movement::default()
    });
    let mut egress = GameEgress::default();
    let (blocked, sent) = transmit(&mut world, &mut egress, 100, 0);
    assert_eq!(read_ack(&blocked), 102);
    assert!(sent.records.is_empty());
    world.acknowledge(
        outcome(Arc::new(record(id.entity, Delivery::CreateBody(id))), true),
        Duration::ZERO,
    );
    let (first, sent) = transmit(&mut world, &mut egress, 100, 1);
    assert_eq!(read_ack(&first), 102);
    assert!(sent.records.contains(&RecordSource::Movement(0)));
    transport_outcome(&mut world, &mut egress, 1, true);
    let history = world
        .body_script
        .as_mut()
        .unwrap()
        .corrections
        .as_mut()
        .unwrap();
    assert_eq!(history.corrected(), Some(100));
    history.record(Movement {
        frame: Some(106),
        ..Movement::default()
    });
    history.record(Movement {
        frame: Some(112),
        ..Movement::default()
    });
    // The owner's correction has its room before the queued records (the
    // policy changed on purpose, DoomfistMoves12: it used to wait until
    // every queued record fit, and a Workshop burst after a checkpoint's
    // teleport held the teleport back for ~0.5 s): at the record cap it
    // goes beside 126 records.
    for i in 0..MAX_ENTITY_RECORDS - 1 {
        world.push(Record::baseline(EntityUpdate {
            entity: 0x8000_0100 + i as u32,
            operation: Some(Operation::Destroy),
            ..EntityUpdate::default()
        }));
    }
    let (crowded, sent) = transmit(&mut world, &mut egress, 107, 2);
    assert_eq!(read_ack(&crowded), 108);
    assert_eq!(sent.records.len(), MAX_ENTITY_RECORDS);
    assert_eq!(sent.records.last(), Some(&RecordSource::Movement(0)));
    transport_outcome(&mut world, &mut egress, 2, true);
    let corrected = |world: &WorldDelivery| {
        world
            .body_script
            .as_ref()
            .unwrap()
            .corrections
            .as_ref()
            .unwrap()
            .corrected()
    };
    assert_eq!(corrected(&world), Some(106));
    // A send the transport refuses commits nothing.
    let rejected = world.send_frame(112, Vec::new(), false, None, &mut egress, |payload| {
        assert_eq!(read_ack(&payload), 114);
        Err(())
    });
    assert!(matches!(rejected, Err(SendError::Transport(()))));
    assert_eq!(corrected(&world), Some(106));
    let (selected, sent) = transmit(&mut world, &mut egress, 112, 3);
    assert_eq!(read_ack(&selected), 114);
    assert_eq!(sent.records, [RecordSource::Movement(0)]);
    assert!(egress.acknowledge(4, 0).packets.is_empty());
    assert!(
        transmit(&mut world, &mut egress, 112, 4)
            .1
            .records
            .is_empty()
    );

    failed.store(true, Ordering::Relaxed);
    let (payload, sent) = transmit(&mut world, &mut egress, 112, 5);
    assert_eq!(read_ack(&payload), 125);
    assert!(world.body_script.is_none());
    assert!(sent.records.is_empty());
    assert!(world.queued.is_empty());
}

/// A graph's teleport of a body that keeps no correction history goes
/// once, after the body's create arrived, in a packet of its pose's frame
/// or later: the mover runs the client's commands, whose frames lead the
/// server's, and a packet can't carry a state of a later frame (the C32S2
/// spawn's "a state of frame 2111 cannot go in packet frame 2109").
#[test]
fn a_teleport_waits_for_the_create_and_a_packet_of_its_frame() {
    let mut world = WorldDelivery::new(OWNER);
    let id = avatar(1, 1);
    world.started = Some(100);
    world.body = Some(body(id));
    world
        .bodies
        .insert(id.entity, (id.generation, Lifetime::Live));
    world.teleported = Some(Movement {
        frame: Some(111),
        ..Movement::default()
    });
    let mut egress = GameEgress::default();
    assert!(
        transmit(&mut world, &mut egress, 111, 0)
            .1
            .records
            .is_empty()
    );
    world.acknowledge(
        outcome(Arc::new(record(id.entity, Delivery::CreateBody(id))), true),
        Duration::ZERO,
    );
    assert!(
        transmit(&mut world, &mut egress, 110, 1)
            .1
            .records
            .is_empty()
    );
    assert_eq!(
        transmit(&mut world, &mut egress, 111, 2).1.records,
        [RecordSource::Movement(0)]
    );
    assert!(
        transmit(&mut world, &mut egress, 112, 3)
            .1
            .records
            .is_empty()
    );
}

#[test]
#[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
fn prepared_worker_resumes_unposed_vm_frames_before_advancing_physics() {
    let runtime = lucy_testkit::runtime_dir();
    let assets = SceneAssets::load(runtime).unwrap();
    let mut scene = assets.prepare(GameMap::practice_range()).unwrap();
    let (factory, _) = crate::body_script::fixture_body_factory();
    scene.owner_body_factory = Some(Arc::new(move |_, spawn, _| {
        Ok(Some(Box::new(factory.start(spawn)?)))
    }));
    let viewer = PlayerAppearance {
        entity: OWNER,
        slot: 0,
        team: 0,
        spawn: 0,
        room: lucy_content::maps::SpawnChoice::First,
        card: &PlayerCard::default(),
    };
    let mut world = WorldDelivery::new(OWNER).unbuffered();
    world.started = Some(FIRST_TICK);
    let hero = scene.heroes().get(SOLDIER).unwrap();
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
    let tick = FIRST_TICK + 1;
    world.queue_commands(tick, &[forward(tick)]);
    assert_eq!(
        world
            .advance_input(&scene, &viewer, RETAIL_QUANTA, 16, None)
            .unwrap(),
        (1, false)
    );
    assert_eq!(world.body_script.as_ref().unwrap().frame, tick);
    let mut egress = GameEgress::default();
    assert!(
        !transmit(&mut world, &mut egress, tick, 0)
            .1
            .records
            .contains(&RecordSource::Movement(0))
    );
    transport_outcome(&mut world, &mut egress, 0, true);
    assert_eq!(
        transmit(&mut world, &mut egress, tick, 1).1.records,
        [RecordSource::Queued(0), RecordSource::Movement(0)]
    );
    transport_outcome(&mut world, &mut egress, 1, true);

    let after_unposed_gap = tick + 400;
    world.queue_commands(after_unposed_gap, &[forward(after_unposed_gap)]);
    for turn in 1..=16 {
        assert_eq!(
            world
                .advance_input(&scene, &viewer, RETAIL_QUANTA, 16, None)
                .unwrap(),
            (16, false)
        );
        assert_eq!(
            world.body_script.as_ref().unwrap().frame,
            tick + 141 + turn * 16
        );
        assert_eq!(world.mover.as_ref().unwrap().pose().frame, Some(tick));
        assert_eq!(world.command_ack(after_unposed_gap), tick);
        assert!(
            transmit(&mut world, &mut egress, after_unposed_gap, turn + 1)
                .1
                .records
                .is_empty()
        );
        world.queue_commands(after_unposed_gap, &[forward(after_unposed_gap)]);
    }
    assert_eq!(
        world
            .advance_input(&scene, &viewer, RETAIL_QUANTA, 16, None)
            .unwrap(),
        (3, false)
    );
    assert!(!world.has_input_work());
    assert_eq!(world.command_ack(after_unposed_gap), after_unposed_gap);
    assert_eq!(world.body_script.as_ref().unwrap().frame, after_unposed_gap);
    assert_eq!(
        world.mover.as_ref().unwrap().pose().frame,
        Some(after_unposed_gap)
    );
    assert_eq!(
        transmit(&mut world, &mut egress, after_unposed_gap, 18)
            .1
            .records,
        [RecordSource::Queued(0), RecordSource::Movement(0)]
    );
}

#[test]
fn possession_and_retirement_wait_when_budget_splits_the_prerequisites() {
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(1001);
    let previous = avatar(1, 1);
    let current = avatar(2, 2);
    world.body = Some(body(current));
    world
        .bodies
        .insert(previous.entity, (1, Lifetime::Retiring));
    world.bodies.insert(current.entity, (2, Lifetime::Live));
    world.push(record(current.entity, Delivery::CreateBody(current)));
    world.push(record(OWNER, Delivery::Possession(current)));
    world.push(record(previous.entity, Delivery::DestroyBody(previous)));
    assert_eq!(eligible(&world), [0, 1, 2]);

    let create = world.ready()[0].tracked();
    world.sent(&[0]); // The packet budget only fit the create.
    assert!(eligible(&world).is_empty());
    world.acknowledge(outcome(Arc::clone(&create), false), Duration::ZERO);
    assert_eq!(eligible(&world), [0, 1, 2]);
    world.sent(&[0]);
    world.acknowledge(outcome(create, true), Duration::ZERO);
    assert_eq!(eligible(&world), [0, 1]);

    let possess = world.ready()[0].tracked();
    world.sent(&[0]);
    assert!(eligible(&world).is_empty());
    world.acknowledge(outcome(possess, true), Duration::ZERO);
    assert_eq!(eligible(&world), [0]);
    let destroy = world.ready()[0].tracked();
    world.sent(&[0]);
    let now = Duration::from_secs(5);
    world.acknowledge(outcome(destroy, true), now);
    assert!(matches!(
        world.bodies[&previous.entity].1,
        Lifetime::ReusableAt(at) if at == now + BODY_REUSE_DELAY
    ));
}

#[test]
fn a_late_ack_or_loss_cannot_resurrect_a_retired_or_reused_body() {
    let mut world = WorldDelivery::new(OWNER);
    world.started = Some(1001);
    let old = avatar(1, 1);
    let reused = avatar(1, 257);
    world.body = Some(body(reused));
    world
        .bodies
        .insert(reused.entity, (reused.generation, Lifetime::Live));
    let stale = Arc::new(record(old.entity, Delivery::CreateBody(old)));
    world.acknowledge(outcome(Arc::clone(&stale), true), Duration::ZERO);
    world.acknowledge(outcome(stale, false), Duration::ZERO);
    assert!(!world.created.contains(&reused.entity));
    assert!(world.queued.is_empty());
    world.acknowledge(
        outcome(Arc::new(record(OWNER, Delivery::Possession(old))), true),
        Duration::ZERO,
    );
    assert!(world.bound.is_none());
}

#[test]
fn ring_reuses_only_acknowledged_destroy_after_the_retention_window() {
    let mut world = WorldDelivery::new(OWNER);
    world.body = Some(body(avatar(255, 255)));
    for suffix in 1..=255 {
        world
            .bodies
            .insert(OWNER | suffix, (u64::from(suffix), Lifetime::Live));
    }
    let target = avatar(1, 1);
    world.bodies.insert(target.entity, (1, Lifetime::Retiring));
    assert_eq!(world.next_body(Duration::from_secs(1000)), None);
    world
        .bodies
        .insert(target.entity, (1, Lifetime::ReusableAt(BODY_REUSE_DELAY)));
    assert_eq!(
        world.next_body(BODY_REUSE_DELAY - Duration::from_millis(1)),
        None
    );
    assert_eq!(world.next_body(BODY_REUSE_DELAY), Some(target.entity));
}

/// A started client whose current body runs `runtime`.
fn scripted_world(owner: u32, id: BodyId, runtime: Box<dyn OwnerBodyRuntime>) -> WorldDelivery {
    let mut world = WorldDelivery::new(owner);
    world.started = Some(100);
    world.body = Some(body(id));
    world.body_script = Some(BodyScript::new(body(id), 100, runtime, owner, 0).unwrap());
    world
}

/// A body whose volleys name an `m_505472EF` actor output
/// ([`OwnerBodyRuntime::projectile_output_due`]).
struct OutputOwner(SyntheticOwner);

impl OwnerBodyRuntime for OutputOwner {
    fn snapshot(&self) -> Option<&Snapshot> {
        self.0.snapshot()
    }

    fn encoder(&self) -> SnapshotEncoder<'_> {
        self.0.encoder()
    }

    fn advance(&mut self, command: Command, mover: &Mover, step: BodyStep) -> io::Result<()> {
        self.0.advance(command, mover, step)
    }

    fn frame_ms(&self) -> u32 {
        self.0.frame_ms()
    }

    fn movement_modifiers(&self) -> Option<&MovementModifiers> {
        self.0.movement_modifiers()
    }

    fn projectile_output_due(&self, _shot: &lucy_script::vm::ShotEvent) -> bool {
        true
    }
}

/// The volley's actor output is written on the volley's own frame
/// (`Component::publish_projectile_entity_output` refuses any other), so
/// the command drain holds after it until the room published the actor;
/// a volley without such an output holds nothing.
#[test]
fn an_output_volley_holds_later_commands_until_the_room_publishes_its_actor() {
    use lucy_script::{
        vm::ShotEvent,
        weapons::{HitDefinition, ProjectileBallistics},
    };
    let id = avatar(1, 1);
    let launch = |world: &mut WorldDelivery| {
        world
            .body_script
            .as_mut()
            .unwrap()
            .launch_projectile(PosedProjectile {
                shot: ShotEvent {
                    entity: id.entity,
                    creator: id.entity,
                    instance: 1,
                    graph: 42,
                    raw_state: 0,
                    frame: 101,
                    time_ms: 101 * FRAME_MS,
                    activation: 1,
                    activation_ms: 101 * FRAME_MS,
                    ordinal: 0,
                    spread: None,
                },
                ballistics: ProjectileBallistics {
                    speed: 50.0,
                    lifetime: 2.0,
                    range: None,
                    definition: Some(0x0400_0000_0000_0c19),
                    direct: Some(HitDefinition {
                        physical: PhysicalImpact::NONE,
                        knockback: None,
                        amount: 40.0,
                        loadout: None,
                        critical: 1.0,
                        falloff: None,
                        tags: Default::default(),
                        allies: false,
                        damage: true,
                        filter: None,
                        aura: None,
                    }),
                    blast: None,
                    actor_radii: Default::default(),
                    body_continuations: 0,
                    map_radius: 0.0,
                    gravity: 0.0,
                    stick: None,
                    bounce: None,
                    landing: None,
                    unmodelled: Vec::new(),
                    ray_profile: None,
                },
                origin: [0.0, 1.0, 0.0],
                direction: [0.0, 0.0, 1.0],
                leased: false,
                server_shown: true,
                spawn: None,
                field: false,
                feet: [0.0; 3],
                volleys: 1,
                projectiles: 1,
                pellets: vec![[0.0, 0.0, 1.0]],
                lift: 0.0,
                expiry_volley: None,
            });
    };
    let output = Box::new(OutputOwner(synthetic_owner(id.entity, 100, Arc::default())));
    let mut world = scripted_world(OWNER, id, output).unbuffered();
    world.queue_commands(101, &[forward(102), forward(103)]);
    assert!(world.has_input_work());
    launch(&mut world);
    assert_eq!(world.body_script.as_ref().unwrap().flights.len(), 1);
    assert!(!world.has_input_work());
    world.release_projectile_outputs();
    assert!(world.has_input_work());

    let plain = Box::new(synthetic_owner(id.entity, 100, Arc::default()));
    let mut world = scripted_world(OWNER, id, plain).unbuffered();
    world.queue_commands(101, &[forward(102)]);
    launch(&mut world);
    assert_eq!(world.body_script.as_ref().unwrap().flights.len(), 1);
    assert!(world.has_input_work());
}

#[test]
fn every_physical_index_keeps_its_damage_and_frozen_canonical_identity() {
    use crate::hitscan::TargetPose;
    use lucy_script::{
        vm::ShotEvent,
        weapons::{HitDefinition, ProjectileBallistics},
    };

    const DEFINITION: u64 = 0x0400_0000_0000_072c;
    let id = avatar(1, 1);
    let leases = ProjectileLeases::new(0, 100, [(DEFINITION, 6)]).unwrap();
    let entities: Vec<_> = (0..6)
        .map(|index| leases.entity(DEFINITION, 100, index).unwrap())
        .collect();
    let runtime = Box::new(synthetic_owner(id.entity, 100, Arc::default()));
    let mut world = scripted_world(OWNER, id, runtime);
    let script = world.body_script.as_mut().unwrap();
    script.projectiles = Some(OwnerProjectiles::new(id.entity, leases));
    script.launch_projectile(PosedProjectile {
        shot: ShotEvent {
            entity: id.entity,
            creator: id.entity,
            instance: 1,
            graph: 42,
            raw_state: 0,
            frame: 100,
            time_ms: 1600,
            activation: 1,
            activation_ms: 1600,
            ordinal: 0,
            spread: None,
        },
        ballistics: ProjectileBallistics {
            speed: 50.0,
            lifetime: 2.0,
            range: None,
            definition: Some(DEFINITION),
            direct: Some(HitDefinition {
                physical: PhysicalImpact::NONE,
                knockback: None,
                amount: 40.0,
                loadout: None,
                critical: 1.0,
                falloff: None,
                tags: Default::default(),
                allies: false,
                damage: true,
                filter: None,
                aura: None,
            }),
            blast: None,
            actor_radii: Default::default(),
            body_continuations: 0,
            map_radius: 0.0,
            gravity: 0.0,
            stick: None,
            bounce: None,
            landing: None,
            unmodelled: Vec::new(),
            ray_profile: None,
        },
        origin: [0.0, 1.0, 0.0],
        direction: [0.0, 0.0, 1.0],
        leased: true,
        server_shown: false,
        spawn: None,
        field: false,
        feet: [0.0; 3],
        volleys: 1,
        projectiles: 6,
        pellets: [
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0],
        ]
        .to_vec(),
        lift: 0.0,
        expiry_volley: None,
    });
    // Six real damaging flights, not six anonymous pellets plus an aim proxy.
    assert_eq!(script.flights.len(), 6);
    assert_eq!(script.fired.len(), 1);
    assert_eq!(script.fired[0].entities, entities);
    assert_eq!(script.fired[0].projectiles, 6);

    // No owner ACK has arrived, and source-body lookup is now unavailable.
    world.body = None;
    let actors: Vec<_> = world.projectile_flights(100).collect();
    assert_eq!(actors.len(), 6);
    for (index, actor) in actors.iter().enumerate() {
        assert_eq!(
            actor.key,
            ProjectileActorKey {
                shot: (id, actors[0].key.token()),
                index: index as u8
            }
        );
        assert_eq!(actor.entity, entities[index]);
        assert_eq!((actor.hero, actor.owner, actor.team), (7, OWNER, 0));
        assert_eq!(world.projectile_shot(actor.key).unwrap().frame, 100);
    }
    let token = actors[0].key.token();
    let owner = world
        .body_script
        .as_mut()
        .unwrap()
        .projectiles
        .as_mut()
        .unwrap();
    assert_eq!(owner.advance(100).len(), 6);
    owner.owner_sent(7, 100, |_, _| Some((1, 1600)), |_, _| false);
    owner.owner_arrival(7, true);
    for &entity in &entities {
        owner.create_arrived(token, entity);
    }
    let targets: Vec<_> = [
        (2, [0.0, 0.0, 0.5]),
        (3, [0.5, 0.0, 0.0]),
        (4, [0.0, 0.0, -0.5]),
    ]
    .into_iter()
    .map(|(entity, feet)| crate::hitscan::ActorTarget {
        entity,
        pose: TargetPose {
            feet,
            height: 2.0,
            radius: 0.1,
            eye: 1.55,
            yaw: 0.0,
            shapes: None,
        },
        relation: crate::hitscan::TargetRelation::Enemy,
    })
    .collect();
    let mut impacts = Vec::new();
    let mut contacts = Vec::new();
    for tick in 101..=104 {
        let before = impacts.len();
        world
            .advance_projectiles(tick, |source, actor, flight, _| {
                assert_eq!(source, id.entity);
                let (key, entity) =
                    actor.expect("every real leased index retains its actor identity");
                let step = flight
                    .advance(tick, &targets, |_, _| true, |_, _, _, _, _| Ok(None))
                    .map_err(io::Error::other)?;
                contacts.extend(step.contacts.iter().map(|&contact| (key, entity, contact)));
                impacts.extend(step.impacts);
                Ok(step.end)
            })
            .unwrap();
        if impacts.len() != before {
            // Even an immediately finished flight is admitted this tick.
            let completed: Vec<_> = world.projectile_flights(tick).collect();
            assert_eq!(completed.len(), 6);
            assert!(
                world
                    .body_script
                    .as_ref()
                    .unwrap()
                    .projectiles
                    .as_ref()
                    .unwrap()
                    .canonical_entity(token, 0)
                    .is_none()
            );
            for actor in completed {
                // The pending network group is gone: context comes from the
                // physical terminal record, not a surviving ACK/id lookup.
                assert_eq!(world.projectile_shot(actor.key).unwrap().frame, 100);
                assert_eq!(actor.entity, entities[usize::from(actor.key.index())]);
                // Later graph retirement cannot convert this normal physical
                // completion into immediate cancellation or another end.
                assert!(!world.end_projectile_flight(actor.key).unwrap());
            }
            world
                .advance_projectiles(tick, |_, _, _, _| {
                    panic!("a completed physical flight cannot step twice")
                })
                .unwrap();
            assert_eq!(world.projectile_flights(tick).count(), 6);
        }
    }
    assert_eq!(impacts.len(), 6);
    assert_eq!(contacts.len(), 6);
    for (index, (key, entity, contact)) in contacts.iter().enumerate() {
        assert_eq!(*key, actors[index].key);
        assert_eq!(*entity, entities[index]);
        assert_eq!(
            contact.disposition,
            crate::projectile_flight::ContactDisposition::End
        );
        assert!(matches!(
            contact.kind,
            crate::projectile_flight::ContactKind::Body { entity, .. }
                if entity == [2, 3, 4][index % 3]
        ));
    }
    for entity in [2, 3, 4] {
        let damage: Vec<_> = impacts
            .iter()
            .filter(|hit| hit.entity == entity)
            .map(|hit| hit.damage)
            .collect();
        assert_eq!(damage, [40.0, 40.0]);
    }
    assert!(world.projectile_flights(105).next().is_none());
}

/// match.py `deliver_body_messages`: a message one body's script sends
/// another (SendGameMessage) runs the other body's entries for it, with its
/// parameters; the sender takes nothing of it, and it goes once.
#[test]
fn a_body_message_runs_the_named_bodys_entries() {
    use crate::body_script::{fixture_body_factory, fixture_graph_factory};
    use lucy_script::wire::Value;
    use serde_json::{Value as Json, json};

    const RECEIVER: u32 = 0xa000_0200;
    let message = "0x0240000000000005";
    let parameter = "0x0D80000000000007";
    let var = |id: u32, entity: bool| json!({"$":"STUConfigVarDynamic","m_identifier":id,"m_60DB8F99":entity});
    let node = |pos: u16, class: &str, fields: Json| {
        let mut fields = fields;
        fields["m_2BBEEAB8"] = json!(false);
        fields["m_ADEB6E05"] = json!(class.contains("Action"));
        json!({"pos":pos,"class":class,"uid":pos,"rid":pos,"remote":-1,"state":null,
            "client_only":false,"server_only":false,"fields":fields})
    };
    let graph = |nodes: Vec<Json>| {
        json!({
            "index":42,"items":nodes.len(),"nodes":nodes,"states":[],"entries":[0],
            "remote":[],"sync_vars":[],"containers":{},"unknown_nodes":[],"fields":{},
            "header":{"m_nodesBitCount":4,"m_statesBitCount":4,
                "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}
        })
    };
    // The sender's entry sends the message to the body in its #90.
    let sender = graph(vec![
        node(
            0,
            "STUStatescriptEntry",
            json!({"m_outPlug":{"$":"Plug","links":[[1,"m_inPlug"]],"m_FF3DAF1E":[]}}),
        ),
        node(
            1,
            "STUStatescriptActionSendGameMessage",
            json!({
                "m_gameMessage":{"m_gameMessage":message},
                "m_target":var(90, true),
                "m_params":[{"m_B5051BCE":parameter,
                    "m_value":{"$":"STUConfigVarInt","m_value":9}}],
            }),
        ),
    ]);
    // The receiver's entry for it keeps the parameter in its #100.
    let receiver = graph(vec![node(
        0,
        "STUStatescriptEntryGameMessage",
        json!({
            "m_gameMessage":{"m_gameMessage":message},
            "m_params":[{"m_B5051BCE":parameter,"m_out_Var":var(100, false)}],
        }),
    )]);
    let (_, spawn) = fixture_body_factory();
    let (sending, receiving) = (
        avatar(1, 1),
        BodyId {
            entity: RECEIVER | 1,
            generation: 1,
        },
    );
    let sender = fixture_graph_factory(
        sender,
        Variables::from([(90, Value::Entity(receiving.entity))]),
    )
    .start(spawn)
    .unwrap();
    let receiver = fixture_graph_factory(receiver, Variables::new())
        .start(OwnerBodySpawn {
            controller: RECEIVER,
            entity: receiving.entity,
            ..spawn
        })
        .unwrap();
    let mut a = scripted_world(OWNER, sending, Box::new(sender));
    let mut b = scripted_world(RECEIVER, receiving, Box::new(receiver));
    let taken = |world: &WorldDelivery| {
        world
            .body_script
            .as_ref()
            .unwrap()
            .runtime
            .snapshot()
            .unwrap()
            .instances[&1]
            .variables
            .get(&100)
            .cloned()
    };
    assert_eq!(taken(&b), None);
    route(&mut [&mut a, &mut b]);
    assert_eq!(taken(&b), Some(Value::Integer(9)));
    assert_eq!(taken(&a), None);
    assert!(a.take_messages().is_empty(), "it went once");
}

/// A body whose script only sends and takes messages.
struct Mailbox {
    owner: SyntheticOwner,
    outbox: Vec<GameMessage>,
    inbox: Arc<Mutex<Vec<u64>>>,
}

impl OwnerBodyRuntime for Mailbox {
    fn snapshot(&self) -> Option<&Snapshot> {
        self.owner.snapshot()
    }

    fn filter_word(&self) -> Option<u64> {
        self.owner.filter_word()
    }

    fn encoder(&self) -> SnapshotEncoder<'_> {
        self.owner.encoder()
    }

    fn advance(&mut self, command: Command, mover: &Mover, step: BodyStep) -> io::Result<()> {
        self.owner.advance(command, mover, step)
    }

    fn frame_ms(&self) -> u32 {
        self.owner.frame_ms()
    }

    fn receive_message(
        &mut self,
        _sender: u32,
        message: u64,
        _parameters: Variables,
    ) -> io::Result<usize> {
        self.inbox.lock().unwrap().push(message);
        Ok(1)
    }

    fn take_messages(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.outbox)
    }
}

/// The players' messages through the room's routing
/// ([`crate::messages::deliver`]), with the players alone.
fn route(worlds: &mut [&mut WorldDelivery]) {
    let mut players = crate::messages::Players::new(worlds, 100);
    let messages = players.take_messages();
    crate::messages::deliver(
        &mut crate::messages::Backlog::default(),
        messages,
        Vec::new(),
        &mut [&mut players],
    );
}

/// match.py `queue_body_message`: a message to an entity no player's body
/// is goes nowhere; one to every entity reaches every body but the
/// sender's, whose own instances took it when it was sent.
#[test]
fn body_messages_reach_the_named_body_or_every_body_but_the_senders() {
    const RECEIVER: u32 = 0xa000_0200;
    const NOBODY: u32 = 0xa000_0901;
    let (sending, receiving) = (
        avatar(1, 1),
        BodyId {
            entity: RECEIVER | 1,
            generation: 1,
        },
    );
    let mail = |target, message| GameMessage {
        sender: sending.entity,
        target,
        message,
        parameters: Variables::new(),
    };
    let outbox = vec![
        mail(lucy_script::mode::EVERY_ENTITY, 7777),
        mail(NOBODY, 1000),
        mail(receiving.entity, 1),
    ];
    let sent = Arc::new(Mutex::new(Vec::new()));
    let received = Arc::new(Mutex::new(Vec::new()));
    let mut a = scripted_world(
        OWNER,
        sending,
        Box::new(Mailbox {
            owner: synthetic_owner(sending.entity, 100, Arc::default()),
            outbox,
            inbox: Arc::clone(&sent),
        }),
    );
    let mut b = scripted_world(
        RECEIVER,
        receiving,
        Box::new(Mailbox {
            owner: synthetic_owner(receiving.entity, 100, Arc::default()),
            outbox: Vec::new(),
            inbox: Arc::clone(&received),
        }),
    );
    route(&mut [&mut a, &mut b]);
    assert_eq!(*received.lock().unwrap(), [7777, 1]);
    assert!(sent.lock().unwrap().is_empty());
}

/// The client's hero settings (21604) reach the current body's graphs as
/// entity variables at once: ALLIED HEALTH BARS is `#8336e`, SHOW FRIENDLY
/// OUTLINES `#27568e`; the hero's own entry wins over the general one, an
/// entry for another hero changes nothing, and each list replaces the last,
/// so a setting it leaves out (the client's DEFAULT) is cleared.
#[test]
fn hero_settings_reach_the_bodys_graphs_as_entity_variables() {
    use crate::body_script::{fixture_body_factory, fixture_graph_factory};
    use lucy_content::hero_settings::{
        ALLIED_HEALTH_BARS, ALLIED_HEALTH_BARS_ALWAYS, ALLIED_HEALTH_BARS_OFF, FRIENDLY_OUTLINES,
        FRIENDLY_OUTLINES_ALWAYS, HeroSetting,
    };
    use lucy_script::wire::Value as ScriptValue;
    use serde_json::json;

    let graph = json!({
        "index":42,"items":1,"states":[],"entries":[0],
        "nodes":[{"pos":0,"class":"STUStatescriptEntry","uid":0,"rid":0,"remote":-1,
            "state":null,"client_only":false,"server_only":false,
            "fields":{"m_2BBEEAB8":false,"m_ADEB6E05":false}}],
        "remote":[],"sync_vars":[],"containers":{},"unknown_nodes":[],"fields":{},
        "header":{"m_nodesBitCount":4,"m_statesBitCount":4,
            "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}
    });
    let (_, spawn) = fixture_body_factory();
    let id = BodyId {
        entity: spawn.entity,
        generation: 1,
    };
    let runtime = fixture_graph_factory(graph, Variables::new())
        .start(spawn)
        .unwrap();
    let mut world = scripted_world(spawn.controller, id, Box::new(runtime));
    let hero = world.body.unwrap().hero;
    let setting = |hero, setting, value| HeroSetting {
        hero,
        setting,
        value,
    };
    let variable = |world: &WorldDelivery, id: u64| {
        world
            .body_script
            .as_ref()
            .unwrap()
            .runtime
            .snapshot()
            .unwrap()
            .variables
            .get(&(id as u32))
            .cloned()
            .filter(|value| *value != ScriptValue::Null)
    };
    let allied = |world: &WorldDelivery| variable(world, ALLIED_HEALTH_BARS);
    let outlines = |world: &WorldDelivery| variable(world, FRIENDLY_OUTLINES);
    assert_eq!(allied(&world), None);
    let always = setting(0, ALLIED_HEALTH_BARS, ALLIED_HEALTH_BARS_ALWAYS);
    world.update_hero_settings(&[always]);
    assert_eq!(
        allied(&world),
        Some(ScriptValue::Asset(ALLIED_HEALTH_BARS_ALWAYS))
    );
    world.update_hero_settings(&[
        always,
        setting(hero + 1, ALLIED_HEALTH_BARS, ALLIED_HEALTH_BARS_OFF),
        setting(0, FRIENDLY_OUTLINES, FRIENDLY_OUTLINES_ALWAYS),
    ]);
    assert_eq!(
        allied(&world),
        Some(ScriptValue::Asset(ALLIED_HEALTH_BARS_ALWAYS))
    );
    assert_eq!(
        outlines(&world),
        Some(ScriptValue::Asset(FRIENDLY_OUTLINES_ALWAYS))
    );
    world.update_hero_settings(&[
        always,
        setting(hero, ALLIED_HEALTH_BARS, ALLIED_HEALTH_BARS_OFF),
    ]);
    assert_eq!(
        allied(&world),
        Some(ScriptValue::Asset(ALLIED_HEALTH_BARS_OFF))
    );
    assert_eq!(outlines(&world), None, "left out: back at DEFAULT");
    world.update_hero_settings(&[]);
    assert_eq!(allied(&world), None);
    assert!(!world.script_failed);
}

/// A body's hero settings are the data's defaults until the client sends a
/// value, read as the client keeps it (`0x7FF789B7F0F0`): Ana's NANO BOOST
/// SENSITIVITY as the bits of an f64, Soldier: 76's HOLD TO SPRINT as 1. A
/// hero's body holds only his own settings and every hero's, and a sent
/// setting at DEFAULT is null.
#[test]
fn hero_settings_are_the_sent_values_else_the_defaults() {
    use lucy_content::{
        hero_settings::{ALLIED_HEALTH_BARS, HeroSetting, HeroSettings},
        heroes::ANA,
    };
    use lucy_script::wire::Value as ScriptValue;

    const NANO_BOOST_SENSITIVITY: u64 = 0x0d80_0000_0000_2582;
    const HOLD_TO_SPRINT: u64 = 0x0d80_0000_0000_1ddc;
    let defaults = HeroSettings::default();
    let ana: Variables = hero_setting_variables(&defaults, ANA).collect();
    assert_eq!(ana.get(&0x2582), Some(&ScriptValue::Float(1.0)));
    assert_eq!(
        ana.get(&(ALLIED_HEALTH_BARS as u32)),
        Some(&ScriptValue::Null)
    );
    assert_eq!(ana.get(&0x1ddc), None, "Soldier: 76's own setting");
    assert_eq!(
        hero_setting_variables(&defaults, SOLDIER)
            .collect::<Variables>()
            .get(&0x1ddc),
        Some(&ScriptValue::Bool(false))
    );

    let mut sent = HeroSettings::default();
    sent.replace(&[
        HeroSetting {
            hero: ANA,
            setting: NANO_BOOST_SENSITIVITY,
            value: 0.5f64.to_bits(),
        },
        HeroSetting {
            hero: SOLDIER,
            setting: HOLD_TO_SPRINT,
            value: 1,
        },
    ]);
    assert_eq!(
        hero_setting_variables(&sent, ANA)
            .collect::<Variables>()
            .get(&0x2582),
        Some(&ScriptValue::Float(0.5))
    );
    assert_eq!(
        hero_setting_variables(&sent, SOLDIER)
            .collect::<Variables>()
            .get(&0x1ddc),
        Some(&ScriptValue::Bool(true))
    );
}

/// The stock body graph `01CF` turns ALLIED HEALTH BARS into target tag
/// `0042`, which the nameplate `0D24` asks of the local view for an ally's
/// health bar (`#17553`): ALWAYS gives it to Soldier: 76 (st116 → st117), on
/// his running body and on the next one; OFF takes Ana's own tag away (st115
/// → st114); DEFAULT (an empty list) does neither. The owner frames the
/// client acknowledges carry each of these states and `#8336e`.
#[test]
#[ignore = "requires a derived 104319 Practice Range pack without bot VM graphs"]
fn allied_health_bars_give_or_take_the_support_tag_of_the_body() {
    use lucy_content::hero_settings::{
        ALLIED_HEALTH_BARS, ALLIED_HEALTH_BARS_ALWAYS, ALLIED_HEALTH_BARS_OFF, HeroSetting,
    };
    use lucy_script::{
        snapshot::ProjectedSnapshot,
        stream::BodyStream,
        vm::{StateKind, TargetTagEffect},
        wire::Value as ScriptValue,
    };
    use std::cell::Cell;

    const SUPPORT_TAG: u64 = 0x0d60_0000_0000_0042;
    let runtime = lucy_testkit::runtime_dir();
    let mut assets = SceneAssets::load(runtime).unwrap();
    // Ana's graphs still have gaps: tolerated, as release builds do.
    assets.set_player_unknowns(lucy_script::vm::Unknowns::Tolerate);
    let scene = assets.prepare(GameMap::practice_range()).unwrap();
    let owner = 0xa000_0100;
    let viewer = PlayerAppearance {
        entity: owner,
        slot: 0,
        team: 0,
        spawn: 0,
        room: lucy_content::maps::SpawnChoice::First,
        card: &PlayerCard::default(),
    };
    let mut world = WorldDelivery::new(owner);
    world.start(&scene, &viewer, FIRST_TICK).unwrap();
    world.created.insert(owner);
    world
        .present(
            &scene,
            crate::mode_view::ModeFrame::Full(scene.mode_ui()),
            FIRST_TICK,
        )
        .unwrap();
    let general = |value| HeroSetting {
        hero: 0,
        setting: ALLIED_HEALTH_BARS,
        value,
    };
    // What the owner's client is sent: the body's first frame, then an
    // owner frame after each change, each acknowledged before the next.
    let open = |world: &WorldDelivery| {
        let script = world.body_script.as_ref().unwrap();
        let encoder = script.runtime.encoder();
        let first = encoder
            .project(script.runtime.snapshot().unwrap(), View::Owner)
            .unwrap();
        let mut stream = BodyStream::<ProjectedSnapshot>::new(script.id.entity);
        let chunk = encoder.queue_full(&mut stream, &first).unwrap();
        stream.create_arrived();
        stream.sent(chunk.last);
        stream.arrived(chunk.last);
        stream
    };
    let frame = Cell::new(FIRST_TICK);
    // The 01CF states 114 (OFF: drop the tag) and 117 (ALWAYS: take it):
    // each one's effect while it is active, which the next owner frame
    // carries, with the setting's variable.
    let tag_states = |world: &WorldDelivery, stream: &mut BodyStream<ProjectedSnapshot>| {
        let script = world.body_script.as_ref().unwrap();
        let snapshot = script.runtime.snapshot().unwrap();
        let encoder = script.runtime.encoder();
        frame.set(frame.get() + 32);
        let kind = stream
            .owner_kind(frame.get(), false, false)
            .unwrap()
            .unwrap();
        let next = encoder
            .project_next(snapshot, stream.base().unwrap().1)
            .unwrap();
        let chunk = encoder
            .queue_delta(stream, &next, kind, FRAME_MS as u32)
            .unwrap()
            .unwrap();
        stream.sent(chunk.last);
        stream.arrived(chunk.last);
        let delivered = stream.base().unwrap().1;
        assert_eq!(
            delivered
                .entity_variable(ALLIED_HEALTH_BARS as u32)
                .filter(|value| **value != ScriptValue::Null),
            snapshot
                .variables
                .get(&(ALLIED_HEALTH_BARS as u32))
                .filter(|value| **value != ScriptValue::Null),
            "#8336e in the owner frame"
        );
        let (&id, instance) = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x01cf)
            .expect("the body runs 01CF");
        [114, 117].map(|raw| {
            let effect = match instance.states.get(&raw) {
                Some(state) if state.active => match state.kind {
                    StateKind::TargetTag { effect } => effect,
                    _ => None,
                },
                _ => None,
            };
            assert_eq!(
                delivered
                    .state(id, raw)
                    .is_some_and(|state| state.is_active()),
                effect.is_some(),
                "st{raw} in the owner frame"
            );
            effect
        })
    };
    let tag = |entity, present| {
        Some(TargetTagEffect {
            entity,
            tag: SUPPORT_TAG,
            present,
        })
    };
    let spawn = |world: &mut WorldDelivery, entity, hero: &Hero| {
        world
            .switch(
                &scene,
                &viewer,
                FIRST_TICK,
                RETAIL_QUANTA,
                entity,
                (hero, SkinTheme::default()),
                true,
            )
            .unwrap();
        assert!(world.body_script.is_some(), "{} has no script", hero.name);
        open(world)
    };
    // The new body's create carries the tags its states took as it started
    // (component 76: added, suppressed), as the update would.
    let created_tags = |world: &WorldDelivery, entity: u32| {
        world.queued.iter().find_map(|record| {
            let Some(Operation::Create(definition)) = &record.update.operation else {
                return None;
            };
            let component = definition
                .components
                .iter()
                .find(|component| record.update.entity == entity && component.index == 76)?;
            match component.fields.as_slice() {
                [
                    Some(ComponentValue::U32Array(added)),
                    Some(ComponentValue::U32Array(suppressed)),
                ] => Some((added.clone(), suppressed.clone())),
                _ => None,
            }
        })
    };

    let soldier = scene.heroes().get(SOLDIER).unwrap();
    let mut stream = spawn(&mut world, owner | 1, soldier);
    assert_eq!(tag_states(&world, &mut stream), [None, None], "DEFAULT");
    world.update_hero_settings(&[general(ALLIED_HEALTH_BARS_ALWAYS)]);
    assert_eq!(
        tag_states(&world, &mut stream),
        [None, tag(owner | 1, true)]
    );
    world.update_hero_settings(&[]);
    assert_eq!(
        tag_states(&world, &mut stream),
        [None, None],
        "back to DEFAULT"
    );
    world.update_hero_settings(&[general(ALLIED_HEALTH_BARS_ALWAYS)]);
    let mut stream = spawn(&mut world, owner | 2, soldier);
    assert_eq!(
        tag_states(&world, &mut stream),
        [None, tag(owner | 2, true)],
        "respawn"
    );
    let (added, suppressed) = created_tags(&world, owner | 2).expect("tags in the create");
    assert!(added.contains(&0x42) && suppressed.is_empty(), "{added:?}");

    let ana = scene.heroes().find_hero("Ana").unwrap();
    let mut stream = spawn(&mut world, owner | 3, ana);
    assert_eq!(
        tag_states(&world, &mut stream),
        [None, None],
        "ALWAYS: a support has it"
    );
    world.update_hero_settings(&[general(ALLIED_HEALTH_BARS_OFF)]);
    assert_eq!(
        tag_states(&world, &mut stream),
        [tag(owner | 3, false), None]
    );
    let mut stream = spawn(&mut world, owner | 4, ana);
    assert_eq!(
        tag_states(&world, &mut stream),
        [tag(owner | 4, false), None],
        "respawn"
    );
    assert_eq!(
        created_tags(&world, owner | 4).map(|(_, suppressed)| suppressed),
        Some(vec![0x42])
    );
    world.update_hero_settings(&[]);
    assert_eq!(
        tag_states(&world, &mut stream),
        [None, None],
        "back to DEFAULT"
    );
    assert!(!world.script_failed);
}

/// The hero settings a body starts with (`hero_setting_defaults`, from
/// `lucy_content::hero_settings::SCRIPT_SETTINGS`) are every setting of
/// the data (`054/0126`) that a node the server runs (not client-only)
/// reads, with the data's hero and default. A setting a networked node reads
/// that the table lacked would be null on the server, and the node could
/// take another branch than the client's. A read is a variable
/// (`STUConfigVarDynamic`) in a node's fields, without the lists that name
/// variables to sync rather than read them: ClientOnlySharedVars
/// (`STU_9D7BF987`) and the remote sync lists (`m_BF5B22B7`, `m_8BF03679`).
#[test]
#[ignore = "requires the 1.74 install and the derived 104319 statescript catalog"]
fn the_script_settings_are_the_hero_settings_server_nodes_read() {
    use std::collections::BTreeSet;

    use lucy_content::hero_settings::{SCRIPT_SETTINGS, ScriptSetting, SettingDefault};
    use lucy_stu::{Asset, Object, Value as Stu};
    use serde_json::Value as Json;

    const INDEX: u64 = 0xffff_ffff_ffff;
    const HERO: u64 = 0x02e0_0000_0000_0000;
    const IDENTIFIER: u64 = 0x0d80_0000_0000_0000;
    fn reads(value: &Json, found: &mut BTreeSet<u64>) {
        match value {
            Json::Object(fields) => {
                if fields.get("$").and_then(Json::as_str) == Some("STUConfigVarDynamic")
                    && let Some(id) = fields.get("m_identifier").and_then(Json::as_u64)
                {
                    found.insert(id);
                }
                fields.values().for_each(|value| reads(value, found));
            }
            Json::Array(values) => values.iter().for_each(|value| reads(value, found)),
            _ => {}
        }
    }
    fn objects<'a>(asset: &'a Asset, object: &'a Object, name: &str) -> Vec<&'a Object> {
        match object.get(name) {
            Some(Stu::Array(values)) => values
                .iter()
                .map(|value| asset.resolve(value).unwrap())
                .collect(),
            other => panic!("{name}: {other:?}"),
        }
    }

    let install = lucy_assets::Install::open(&lucy_testkit::game_dir(), "enUS").unwrap();
    let guid = install
        .guids(0x054)
        .into_iter()
        .find(|guid| guid & INDEX == 0x126)
        .unwrap();
    let asset = install.stu(guid).unwrap();
    let reference = |object: &Object, name: &str| match object.get(name) {
        Some(Stu::Guid(guid)) => guid & INDEX,
        _ => 0,
    };
    let setting = |hero: u64, object: &Object| {
        let default = object.get("m_default");
        let default = match (object.class_name(), default) {
            (Some("STUHeroSettingBool"), Some(Stu::Int(value))) => {
                SettingDefault::Bool(*value != 0)
            }
            (Some("STUHeroSettingBool"), Some(Stu::UInt(value))) => {
                SettingDefault::Bool(*value != 0)
            }
            (Some("STUHeroSettingFloat"), Some(Stu::Float(value))) => {
                SettingDefault::Float(*value as f32)
            }
            (Some("STUHeroSettingIdentifier"), _) => SettingDefault::Identifier(
                Some(reference(object, "m_default"))
                    .filter(|&index| index != 0)
                    .map(|index| IDENTIFIER | index),
            ),
            (class, default) => panic!("{class:?} with the default {default:?}"),
        };
        ScriptSetting {
            hero: if hero == 0 { 0 } else { HERO | hero },
            setting: IDENTIFIER | reference(object, "m_identifier"),
            default,
        }
    };
    let root = asset.root().unwrap();
    let mut data: Vec<_> = objects(&asset, root, "m_142A3CA9")
        .into_iter()
        .map(|object| setting(0, object))
        .collect();
    for hero in objects(&asset, root, "m_heroSpecificSettings") {
        let index = reference(hero, "m_hero");
        data.extend(
            objects(&asset, hero, "m_settings")
                .into_iter()
                .map(|object| setting(index, object)),
        );
    }
    assert_eq!(data.len(), 91, "the settings of 054/0126");

    let graphs =
        GraphStore::load(lucy_testkit::runtime_dir().join("data/game_graphs_174.json.gz")).unwrap();
    let mut read = BTreeSet::new();
    for index in graphs.graph_indexes() {
        let nodes = graphs.graph(index).unwrap().nodes.iter();
        for node in nodes.filter(|node| !node.client_only && node.class != "STU_9D7BF987") {
            let Json::Object(fields) = &node.fields else {
                continue;
            };
            for (name, value) in fields {
                if name != "m_BF5B22B7" && name != "m_8BF03679" {
                    reads(value, &mut read);
                }
            }
        }
    }
    let key = |setting: &ScriptSetting| (setting.hero, setting.setting);
    let mut expected: Vec<_> = data
        .into_iter()
        .filter(|setting| read.contains(&(setting.setting & INDEX)))
        .collect();
    expected.sort_by_key(key);
    let mut table = SCRIPT_SETTINGS.to_vec();
    table.sort_by_key(key);
    assert_eq!(table, expected);
}

mod capture_point;
mod hero_moves;
mod hero_select;
mod hero_switch;
mod hurt;
mod input_timing;
mod messages;
mod multikills;
mod placement_confirm;
mod recovery;

mod spawn_room;
mod workshop;

#[test]
fn external_pushes_open_a_finite_owner_record_window_without_a_discontinuity() {
    use lucy_physics::{contact::world::ContactWorld, mover::settings::MoverSettings};
    let by = Shooter {
        source: 0xa000_0201,
        owner: Some(0xa000_0200),
        team: 1,
        bot: false,
    };
    for direct in [false, true] {
        let mut world = WorldDelivery::new(OWNER);
        let id = avatar(1, 1);
        let uncorrected = u64::MAX;
        assert!(!CORRECTED_HEROES.contains(&uncorrected));
        world.started = Some(100);
        activate_script(
            &mut world,
            id,
            uncorrected,
            Arc::new(AtomicBool::new(false)),
        );
        world.mover = Some(
            Mover::new(
                MoverSettings::default(),
                Arc::new(ContactWorld::new(Vec::new()).unwrap()),
                [0.0, 20.0, 0.0],
                0,
                u16::MAX,
            )
            .unwrap(),
        );
        let before = world.mover.as_ref().unwrap().pose();
        {
            let history = world
                .body_script
                .as_mut()
                .unwrap()
                .corrections
                .as_mut()
                .unwrap();
            history.record(Movement {
                frame: Some(100),
                ..before
            });
            assert!(history.candidate(100, true).is_none());
        }
        let pushed = if direct {
            world.knock_force(id.entity, [14.0, 2.0, 0.0], 14.0, by, Duration::ZERO)
        } else {
            world.knock(id.entity, [14.0, 2.0, 0.0], by, Duration::ZERO)
        };
        assert!(pushed);
        assert_eq!(world.mover.as_ref().unwrap().pose(), before);
        let script = world.body_script.as_mut().unwrap();
        let through = 101 + RECORD_TAIL_MS.div_ceil(script.runtime.frame_ms());
        let history = script.corrections.as_mut().unwrap();
        for frame in [101, through, through + 1] {
            history.record(Movement {
                frame: Some(frame),
                ..before
            });
        }
        assert_eq!(history.candidate(101, true).unwrap().frame(), 101);
        assert_eq!(history.candidate(through, true).unwrap().frame(), through);
        assert!(history.candidate(through + 1, true).is_none());
        assert_eq!(
            world.mover.as_ref().unwrap().pose().discontinuity,
            before.discontinuity
        );
    }
}
