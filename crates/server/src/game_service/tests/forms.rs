//! Heroes who control another body (`STU_5AFB02C7`), played over the wire
//! in a Hanamura Skirmish whose Workshop rules put them outside their spawn
//! room and give them what the test needs. The Practice Range has no match
//! flow, so no rule starts there.

use super::*;
use lucy_content::{
    maps::{GameModes, MODES_FILE, MapCatalog},
    parameters::PICK_HERO,
};
use lucy_script::vm::Unknowns;
use lucy_sim::scene_assets::SceneAssets;
use std::collections::BTreeSet;

const ULTIMATE: u32 = 0x20;

/// On the walkway in front of point A, the way to walk from it, and the
/// ground 9.5 m that way (docs/dev/testing.md, "Game checks").
const PLACE: [f64; 3] = [5.5, 0.0, -3.078];
const AHEAD: [f64; 3] = [8.5, 1.156, 6.0];

/// A rule that runs `actions` once for each player of `team` (`Team 1`,
/// `All`) whose body is there.
fn rule(team: &str, actions: &str) -> String {
    format!(
        "rule(\"{team}\")\n{{\n\tevent\n\t{{\n\t\tOngoing - Each Player;\n\t\t{team};\n\t\tAll;\n\t}}\n\n\
         \tconditions\n\t{{\n\t\tHas Spawned(Event Player) == True;\n\t}}\n\n\
         \tactions\n\t{{\n{actions}\n\t}}\n}}\n"
    )
}

fn teleport([x, y, z]: [f64; 3]) -> String {
    format!("Wait(1, Ignore Condition);\nTeleport(Event Player, Vector({x}, {y}, {z}));\n")
}

/// The yaw from `from` to `to`, as a command has it.
fn yaw(from: [f64; 3], to: [f64; 3]) -> i16 {
    let turn = (to[0] - from[0]).atan2(to[2] - from[2]);
    (turn * 32768.0 / std::f64::consts::PI).round() as i32 as i16
}

/// The players (team, hero name) in the match, each with his hero picked.
fn workshop_world<const N: usize>(
    rules: &str,
    players: [(u8, &str); N],
) -> (Lockstep, Arc<Schemas>, Arc<SceneAssets>, [Watcher; N]) {
    let runtime = lucy_testkit::runtime_dir();
    let data = runtime.join("data");
    let catalog = Arc::new(lucy_workshop::Catalog::load(&data).unwrap());
    let logic = Arc::new(lucy_workshop::parse(rules, &catalog).unwrap().logic);
    let maps = MapCatalog::load(&data)
        .unwrap()
        .with_modes(GameModes::load(data.join(MODES_FILE)).unwrap());
    let hanamura = maps
        .map_catalog()
        .into_iter()
        .find(|listing| listing.name == "Hanamura")
        .unwrap();
    let map = maps
        .game_map(
            hanamura.guid,
            lucy_sim::match_flow::SKIRMISH,
            "Assault",
            false,
            &[1, 1],
        )
        .expect("Hanamura in Assault");
    let mut assets = SceneAssets::load(&runtime)
        .unwrap()
        .with_collision_build(collision_build(lucy_testkit::game_dir()));
    assets.set_player_unknowns(Unknowns::Tolerate);
    let assets = Arc::new(assets);
    let schemas = Arc::new(Schemas::game(&runtime).unwrap());
    let server = Lockstep::new(Arc::clone(&schemas)).unwrap();
    let prepare = {
        let (assets, map) = (Arc::clone(&assets), map.clone());
        Box::new(move || assets.prepare(map))
    };
    let members = players
        .iter()
        .enumerate()
        .map(|(slot, &(team, _))| WorldPlayer {
            player: MatchPlayer {
                name: format!("player{slot}#1111"),
                team,
                tournament: false,
                ranked: false,
            },
            card: PlayerCard::default(),
            hero: 0,
        })
        .collect();
    let tickets = server
        .open_world(MATCH, map, members, None, prepare)
        .unwrap();
    assert!(server.attach_workshop(MATCH, logic, catalog).unwrap());
    server.await_scenes();
    let mut watchers: [Watcher; N] = std::array::from_fn(|slot| {
        let mut client = Client::new(&server, &tickets[slot]);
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
    });
    let mut all: Vec<&mut Watcher> = watchers.iter_mut().collect();
    pump_until(&mut all, &schemas, "the instances", |watchers| {
        watchers.iter().all(|watcher| {
            watcher
                .datagrams
                .iter()
                .any(|(messages, _)| messages.iter().any(|message| message.id == 20300))
        })
    });
    for watcher in &mut all {
        let loaded = encode(&schemas, 21602, &Fields::new()).unwrap();
        let mut payload = BitWriter::new();
        write_channel(&mut payload, &[(0, loaded)], &[]).unwrap();
        watcher.client.send(ACK, payload.into_bytes());
    }
    // Skirmish has no assembly or setup: they pick once the world settled.
    let world = all[0].client.now();
    pump_within(
        &mut all,
        &schemas,
        "the round",
        Duration::from_secs(6),
        |watchers| watchers[0].client.now() >= world + Duration::from_secs(4),
    );
    for (watcher, (_, name)) in all.iter_mut().zip(players) {
        let hero = assets.heroes().find_hero(name).unwrap().guid;
        let owner = watcher.owner;
        send_player_message(
            &mut watcher.client,
            &schemas,
            owner,
            1,
            PICK_HERO,
            hero.to_le_bytes().to_vec(),
        );
    }
    (server, schemas, assets, watchers)
}

/// The first player's input: his client's next command frame.
struct Play {
    schemas: Arc<Schemas>,
    next: u32,
    yaw: i16,
}

impl Play {
    /// Hold `buttons` for `seconds`, or until `done`; whether it was.
    fn hold(
        &mut self,
        server: &Lockstep,
        player: &mut Watcher,
        seconds: f64,
        (buttons, forward): (u32, bool),
        done: impl Fn(&Lockstep, &Watcher) -> bool,
    ) -> bool {
        let end = server.now() + Duration::from_secs_f64(seconds);
        while server.now() < end {
            if done(server, player) {
                return true;
            }
            send_input(player, &mut self.next, self.yaw, 0, buttons, forward);
            player.pump(&self.schemas);
        }
        false
    }

    fn wait(&mut self, server: &Lockstep, player: &mut Watcher, seconds: f64) {
        self.hold(server, player, seconds, (0, false), |_, _| false);
    }

    fn until(
        &mut self,
        server: &Lockstep,
        player: &mut Watcher,
        (what, seconds): (&str, f64),
        done: impl Fn(&Lockstep, &Watcher) -> bool,
    ) {
        assert!(
            self.hold(server, player, seconds, (0, false), done),
            "waiting for {what}: {:?}, {:?}",
            possessed_bodies(player),
            server.workshop_report(MATCH),
        );
    }
}

fn destroyed(watcher: &Watcher, entity: u32) -> bool {
    watcher
        .find(0, |record| {
            record.entity == entity && record.operation == Some(3)
        })
        .is_some()
}

/// What the graphs of D.Va's mech `mech` leave open now, each as (graph,
/// node, class or issue).
pub(super) fn mech_gaps(server: &Lockstep, mech: u32) -> BTreeSet<(u32, Option<u16>, String)> {
    server.bodies(MATCH).unwrap()[0]
        .content_gaps
        .iter()
        .filter(|(body, ..)| *body == mech)
        .map(|(_, graph, node, what)| (*graph, *node, what.clone()))
        .collect()
}

/// The gaps the D.Va tests pass over in her mech, whole: another one fails
/// them. None decides who she controls, where she comes out or her health.
const MECH_GAPS: [(u32, u16, &str); 4] = [
    // The Unkillable floor's `m_69603948` (true; `m_source` is unset here):
    // unread, true too on the floors of the barriers and of Echo's copy.
    // `a_wrecked_mech_puts_dva_out_with_her_own_health` holds the floor to
    // what it must do.
    (0x0276, 22, "STU_61FE0F01"),
    // Server-only, on every deployable; no known effect.
    (0x0276, 44, "STU_A90C5991"),
    // The voice set her lines in the mech come from.
    (0x0276, 50, "STU_353AF1A9"),
    // Names an identifier on her controller, for no reader Lucy knows.
    (0x0276, 88, "STU_E9485CAF"),
];

/// What its graphs also pass over once the mode entity wrecks it.
const WRECK_GAPS: [(u32, u16, &str); 5] = [
    // Whom her voice lines address (`STU_ED45C5E8`): nobody.
    (0x01ca, 106, "STU_ED45C5E8"),
    (0x01ca, 126, "STU_ED45C5E8"),
    // The attacker's owner: the mode entity has none. Both nodes then take
    // the attacker itself.
    (0x01cf, 199, "STU_F76C486C"),
    (0x0276, 117, "STU_F76C486C"),
    // Invincible with no `m_target`: the wreck itself.
    (0x0276, 20, "STU_D07EBF01"),
];

/// What they pass over while it self-destructs. None decides whom the blast
/// hits or how hard (`0B2F` pos8 and pos22).
const SELF_DESTRUCT_GAPS: [(u32, u16, &str); 7] = [
    // Whom her voice lines address: nobody.
    (0x01ca, 126, "STU_ED45C5E8"),
    (0x0b2f, 61, "STU_ED45C5E8"),
    // A contact set on each body the blast hits, beside its damage (pos22),
    // as a melee hit's (`0043`): it runs only once somebody is hit.
    (0x0b2f, 46, "STU_23A00A53"),
    // Server-only: the blast's place, radius, team and time left, for no
    // reader Lucy knows (Pulse Bomb `0C1B` has it too).
    (0x0b2f, 49, "STU_D74BF5C8"),
    // Server-only, on 23 graphs; it names the mech itself.
    (0x0b2f, 51, "STU_F08E1453"),
    (0x0b2f, 52, "STU_F08E1453"),
    // Pushes loose props about.
    (0x0b2f, 65, "STUStatescriptStatePhysicsExplosion"),
];

fn gaps_of(known: &[(u32, u16, &str)]) -> BTreeSet<(u32, Option<u16>, String)> {
    known
        .iter()
        .map(|&(graph, node, what)| (graph, Some(node), what.to_owned()))
        .collect()
}

pub(super) fn known_mech_gaps() -> BTreeSet<(u32, Option<u16>, String)> {
    gaps_of(&MECH_GAPS)
}

/// D.Va in her mech walks off, self-destructs and calls a new one, all by
/// her graphs: she comes out where the mech stands, not where it was made
/// (`026A` st45 hangs her on it); her old mech goes 3.3 s later (`0B2F`
/// st6 and st4), and its blast kills the enemy near it, not her, and fills
/// Call Mech; the next one is another `0407` that she controls 0.2 + 1.75 s
/// after the press (st6, st43). Her own body lives through it all and stays
/// her primary one.
#[test]
#[ignore = "requires an Overwatch 1.74 install"]
fn dva_leaves_her_mech_where_it_stands_and_calls_a_new_one() {
    let rules = rule(
        "Team 1",
        &(teleport(PLACE) + "Set Ultimate Charge(Event Player, 100);"),
    ) + &rule("Team 2", &teleport(AHEAD));
    let (mut server, schemas, _, [mut dva, mut enemy]) =
        workshop_world(&rules, [(0, "D.Va"), (1, "Soldier: 76")]);
    let pilot = dva.owner | 1;
    let mut play = Play {
        schemas: Arc::clone(&schemas),
        next: dva.tick + 1,
        yaw: yaw(PLACE, AHEAD),
    };
    let mut idle = Play {
        schemas,
        next: enemy.tick + 1,
        yaw: 0,
    };
    let enemy_health = |server: &Lockstep| server.bodies(MATCH).unwrap()[1].health_totals;
    let feet = |server: &Lockstep| server.bodies(MATCH).unwrap()[0].position.unwrap();
    let flat = |a: [f64; 3], b: [f64; 3]| (a[0] - b[0]).hypot(a[2] - b[2]);
    let in_mech =
        |_: &Lockstep, dva: &Watcher| possessed_bodies(dva).is_some_and(|[body, ..]| body != pilot);
    play.until(&server, &mut dva, ("her mech", 10.0), in_mech);
    let mech = possessed_bodies(&dva).unwrap()[0];
    assert_eq!(possessed_bodies(&dva), Some([mech, mech, pilot]));
    // The enemy's client goes on sending its commands, so that he is placed.
    let settled = server.now() + Duration::from_secs(5);
    while server.now() < settled {
        play.wait(&server, &mut dva, 0.05);
        idle.wait(&server, &mut enemy, 0.05);
    }
    let made = feet(&server);
    assert!(flat(made, PLACE) < 0.5, "she stands at {made:?}");
    let target = server.bodies(MATCH).unwrap()[1].position.unwrap();
    assert!(flat(target, AHEAD) < 0.5, "the enemy stands at {target:?}");
    play.hold(&server, &mut dva, 0.8, (0, true), |_, _| false);
    play.wait(&server, &mut dva, 1.0);
    let stood = feet(&server);
    assert!(
        flat(stood, made) > 3.0,
        "the mech walked from {made:?} to {stood:?}"
    );

    // Self-Destruct.
    let out = |_: &Lockstep, dva: &Watcher| possessed_bodies(dva) == Some([pilot; 3]);
    let pressed = server.now();
    assert!(
        play.hold(&server, &mut dva, 1.0, (ULTIMATE, false), out),
        "she stayed in the mech"
    );
    let left = feet(&server);
    assert!(
        flat(left, stood) < 0.05,
        "she left at {left:?}, the mech at {stood:?}"
    );
    // The blast comes 3 s after the press (`0B2F` st6); it goes 0.3 s later.
    play.wait(&server, &mut dva, 2.8);
    assert_eq!(enemy_health(&server), Some([200.0, 200.0]));
    play.until(&server, &mut dva, ("the blast", 0.4), |server, _| {
        enemy_health(server) == Some([0.0, 200.0])
    });
    let mut gaps = mech_gaps(&server, mech);
    play.until(&server, &mut dva, ("the mech's end", 5.0), |_, dva| {
        destroyed(dva, mech)
    });
    assert_eq!(
        server.bodies(MATCH).unwrap()[0].health_totals,
        Some([150.0, 150.0]),
        "her own blast spares her"
    );
    let fuse = (server.now() - pressed).as_secs_f64();
    assert!((3.3..3.7).contains(&fuse), "it went after {fuse} s");

    // Call Mech.
    play.wait(&server, &mut dva, 0.5);
    let pressed = server.now();
    play.hold(&server, &mut dva, 0.1, (ULTIMATE, false), |_, _| false);
    play.until(&server, &mut dva, ("a new mech", 4.0), in_mech);
    let boarding = (server.now() - pressed).as_secs_f64();
    assert!(
        (1.95..2.35).contains(&boarding),
        "she boarded after {boarding} s"
    );
    let called = possessed_bodies(&dva).unwrap();
    assert_eq!(called, [called[0], called[0], pilot]);
    assert_ne!(called[0], mech, "the new mech is another entity");
    assert!(
        dva.find(0, |record| {
            record.entity == called[0] && record.is_create() && record.definition == Some(0x0407)
        })
        .is_some()
    );
    assert!(!destroyed(&dva, pilot), "her own body lives on");
    gaps.extend(mech_gaps(&server, called[0]));
    assert_eq!(gaps, &known_mech_gaps() | &gaps_of(&SELF_DESTRUCT_GAPS));
    server.stop().unwrap();
}

/// D.Va's mech changes hands four ways while her client and an enemy's lose
/// every third datagram: she takes the first one at her spawn, is put out
/// of its wreck, takes a called one that both clients watched land, and
/// leaves it to its Self-Destruct. Each client has every script instance a
/// frame changes (`Watcher::record`), and the scripts of each body she is
/// in.
#[test]
#[ignore = "requires an Overwatch 1.74 install"]
fn both_clients_follow_dva_through_her_mechs_with_datagrams_lost() {
    let rules = rule(
        "Team 1",
        &(teleport(PLACE)
            + "Wait(3, Ignore Condition);\n\
               Damage(Event Player, Null, 5000);\n\
               Wait(1.5, Ignore Condition);\n\
               Set Ultimate Charge(Event Player, 100);\n\
               Wait(8, Ignore Condition);\n\
               Set Ultimate Charge(Event Player, 100);"),
    ) + &rule("Team 2", &teleport(AHEAD));
    let (mut server, schemas, _, [mut dva, mut enemy]) =
        workshop_world(&rules, [(0, "D.Va"), (1, "Soldier: 76")]);
    let pilot = dva.owner | 1;
    dva.client.loses_every = 3;
    enemy.client.loses_every = 3;
    let mut hers = Play {
        schemas: Arc::clone(&schemas),
        next: dva.tick + 1,
        yaw: yaw(PLACE, AHEAD),
    };
    let mut his = Play {
        schemas,
        next: enemy.tick + 1,
        yaw: 0,
    };
    // They go on in turns until `done`, she with a tap of `buttons` in each.
    let mut both = |what: &str,
                    seconds: f64,
                    (buttons, forward): (u32, bool),
                    done: &dyn Fn(&Watcher, &Watcher) -> bool| {
        let end = server.now() + Duration::from_secs_f64(seconds);
        while !done(&dva, &enemy) {
            assert!(
                server.now() < end,
                "waiting for {what}: {:?}, {:?}",
                possessed_bodies(&dva),
                server.workshop_report(MATCH),
            );
            hers.hold(&server, &mut dva, 0.05, (buttons, forward), |_, _| false);
            hers.hold(&server, &mut dva, 0.05, (0, forward), |_, _| false);
            his.wait(&server, &mut enemy, 0.05);
        }
        possessed_bodies(&dva).unwrap()[0]
    };
    // She controls a body, and both clients have its scripts.
    let controls = |dva: &Watcher, enemy: &Watcher, wanted: &dyn Fn(u32) -> bool| {
        possessed_bodies(dva).is_some_and(|[body, ..]| {
            wanted(body)
                && [dva, enemy]
                    .iter()
                    .all(|watcher| watcher.client.hosts.instances(body).next().is_some())
        })
    };
    let first = both("her mech", 10.0, (0, false), &|dva, enemy| {
        controls(dva, enemy, &|body| body != pilot)
    });
    both("the eject", 10.0, (0, true), &|dva, enemy| {
        controls(dva, enemy, &|body| body == pilot)
    });
    let called = both("a called mech", 10.0, (ULTIMATE, false), &|dva, enemy| {
        controls(dva, enemy, &|body| body != pilot)
    });
    assert_ne!(called, first);
    both("the way out", 12.0, (ULTIMATE, true), &|dva, enemy| {
        controls(dva, enemy, &|body| body == pilot)
    });
    both("the blast", 8.0, (0, true), &|dva, enemy| {
        destroyed(dva, called) && destroyed(enemy, called)
    });
    for watcher in [&dva, &enemy] {
        assert!(!destroyed(watcher, pilot), "her own body lives on");
    }
    server.stop().unwrap();
}

/// A client's second command comes late, and another one later on: the
/// server's ticks go on without them. The client still reads every owner
/// frame (`ScriptHosts::receive`). D.Va's pilot, set aside for the mech in
/// the first of those ticks, runs ahead of the commands (four of the first
/// seven starts recorded in the game): a first owner frame not past the
/// datagram of her full frame leaves her script standing still, and the
/// pilot pushes the mech from inside.
#[test]
#[ignore = "requires an Overwatch 1.74 install"]
fn a_client_reads_every_owner_frame_while_its_commands_come_late() {
    let rules = rule("Team 1", &teleport(PLACE));
    for hero in ["Soldier: 76", "D.Va"] {
        eprintln!("{hero}");
        let (mut server, schemas, _, [mut player]) = workshop_world(&rules, [(0, hero)]);
        let body = player.owner | 1;
        let joined = server.now() + Duration::from_secs(10);
        while player
            .find(0, |record| record.entity == body && record.is_create())
            .is_none()
        {
            assert!(server.now() < joined, "{hero}'s body never came");
            player.pump(&schemas);
        }
        let mut play = Play {
            schemas,
            next: player.tick + 1,
            yaw: yaw(PLACE, AHEAD),
        };
        for _ in 0..2 {
            send_input(&mut player, &mut play.next, play.yaw, 0, 0, false);
            // Two ticks late the first owner frame still comes past the
            // full one's.
            for _ in 0..3 {
                player.pump(&play.schemas);
            }
            play.wait(&server, &mut player, 1.0);
        }
        let mech = possessed_bodies(&player).is_some_and(|[held, ..]| held != body);
        assert_eq!(mech, hero == "D.Va", "{hero} plays a body of its own");
        server.stop().unwrap();
    }
}

/// More damage than her mech holds wrecks it and puts D.Va out of it alive
/// (`0276` st13's floor, `016C`'s eject): her own 150 health is whole.
/// Neither the rest of that damage follows her nor a second such hit in
/// the same tick, which finds the mech at its floor of 1 and deals nothing;
/// the next hit after she is out is hers. The wreck goes.
#[test]
#[ignore = "requires an Overwatch 1.74 install"]
fn a_wrecked_mech_puts_dva_out_with_her_own_health() {
    let wreck = teleport(PLACE)
        + "Wait(1, Ignore Condition);\n\
           Damage(Event Player, Null, 5000);\n\
           Damage(Event Player, Null, 5000);\n\
           Wait(1.5, Ignore Condition);\n\
           Damage(Event Player, Null, 50);";
    let count = "rule(\"hits\")\n{\n\tevent\n\t{\n\t\tPlayer Took Damage;\n\t\tAll;\n\t\tAll;\n\t}\n\n\
                 \tactions\n\t{\n\t\tModify Player Variable(Event Player, B, Add, 1);\n\
                 \t\tModify Player Variable(Event Player, C, Add, Event Damage);\n\t}\n}\n";
    let rules = rule("All", &wreck) + count;
    let (mut server, schemas, _, [mut dva]) = workshop_world(&rules, [(0, "D.Va")]);
    let pilot = dva.owner | 1;
    let mut play = Play {
        schemas,
        next: dva.tick + 1,
        yaw: yaw(PLACE, AHEAD),
    };
    let health = |server: &Lockstep| server.bodies(MATCH).unwrap()[0].health_totals;
    // Damage events so far, and what they dealt.
    let hits = |server: &Lockstep| server.bodies(MATCH).unwrap()[0].workshop[1..3].to_vec();
    let count = |hits, dealt| [hits, dealt].map(lucy_script::wire::Value::Float).to_vec();
    play.until(&server, &mut dva, ("her mech", 10.0), |_, dva| {
        possessed_bodies(dva).is_some_and(|[body, ..]| body != pilot)
    });
    let mech = possessed_bodies(&dva).unwrap()[0];
    assert_eq!(health(&server), Some([600.0, 600.0]));
    play.until(&server, &mut dva, ("the eject", 6.0), |_, dva| {
        possessed_bodies(dva) == Some([pilot; 3])
    });
    assert_eq!(health(&server), Some([150.0, 150.0]));
    assert_eq!(hits(&server), count(1.0, 599.0));
    assert_eq!(
        mech_gaps(&server, mech),
        &known_mech_gaps() | &gaps_of(&WRECK_GAPS)
    );
    play.until(&server, &mut dva, ("the next hit", 3.0), |server, _| {
        health(server) != Some([150.0, 150.0])
    });
    assert_eq!(health(&server), Some([100.0, 150.0]));
    assert_eq!(hits(&server), count(2.0, 649.0));
    play.until(&server, &mut dva, ("the wreck's end", 10.0), |_, dva| {
        destroyed(dva, mech)
    });
    assert!(!destroyed(&dva, pilot), "her own body lives on");
    server.stop().unwrap();
}
