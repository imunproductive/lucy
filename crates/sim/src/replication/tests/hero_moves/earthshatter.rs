//! Reinhardt's Earthshatter (`00BE`) on Hanamura, as his client ran it in
//! the game (2026-12-25, refs `StatusEarthshatter.md`): its wave's front
//! over the map's own collision, and the bodies it strikes.

use super::*;
use crate::combat::PosedShot;
use lucy_physics::contact::math::ContactFrame;
use lucy_script::vm::{Admission, HullCast, ModelActor, Surroundings, TargetCandidate, WaveFront};

const REINHARDT: u64 = 0x02e0_0000_0000_0007;
const ULTIMATE: u32 = 0x20;
const ABILITY: u32 = 0x00be;
/// The Shockwave st0.
const WAVE: u16 = 0;
const ENEMY: u32 = 0xa000_0201;
/// A barrier's target tag, and Reinhardt's barrier.
const BARRIER_TAG: u64 = 0x0d60_0000_0000_003a;
const BARRIER: u64 = 0x0400_0000_0000_011a;

/// A Roadhog or a smaller hero.
const WIDE: [f64; 2] = [0.7, 2.3];
const SLIM: [f64; 2] = [0.5, 2.0];

fn body(entity: u32, team: u8, feet: [f64; 3], [radius, height]: [f64; 2]) -> TargetCandidate {
    TargetCandidate {
        published_hero: None,
        entity,
        velocity: None,
        possession: lucy_script::expr::BodyPossession::same(Some(entity)),
        team: Some(team),
        dead: false,
        filter: crate::scene::body_filter(
            lucy_script::vm::BodyRole::Hero,
            0x80_0000 << team,
            false,
        ),
        controller: None,
        player: None,
        ai: false,
        ai_control: None,
        feet,
        eye_position: None,
        height,
        radius,
        yaw: 0.0,
        tags: None,
        health: None,
        spawned: Vec::new(),
        movement_parent: None,
        hardpoints: None,
        transform: None,
        model_frames: None,
    }
}

/// What an Earthshatter did: its front after each step, and its health
/// changes with the step they came in at.
struct Shatter {
    fronts: Vec<WaveFront>,
    struck: Vec<(usize, u32, f64)>,
}

impl Player {
    fn earthshatter(&mut self, yaw: i32, bodies: &[TargetCandidate]) -> Shatter {
        let own = self.world.current_body().unwrap();
        let cost = self
            .world
            .entity_variables()
            .iter()
            .find(|(entity, _)| *entity == own)
            .and_then(|(_, values)| values.get(&338).cloned())
            .expect("the ultimate's cost");
        self.world
            .body_script
            .as_mut()
            .unwrap()
            .runtime
            .set_entity_variables(&Variables::from([(
                lucy_script::ultimate::ULT_CHARGE,
                cost,
            )]))
            .unwrap();
        let mut candidates = vec![body(own, 0, self.position(), WIDE)];
        candidates.extend_from_slice(bodies);
        self.world.set_target_candidates(&candidates);
        self.press(ULTIMATE, yaw);
        let mut shatter = Shatter {
            fronts: Vec::new(),
            struck: Vec::new(),
        };
        for _ in 0..200 {
            self.idle(1, yaw);
            let front = self
                .snapshot()
                .instances
                .values()
                .find(|instance| instance.graph == ABILITY)
                .and_then(|instance| instance.states.get(&WAVE))
                .filter(|state| state.active)
                .and_then(|state| state.front.clone());
            if let Some(front) = front
                && shatter.fronts.last() != Some(&front)
            {
                shatter.fronts.push(front);
            }
            for shot in self.world.take_shots() {
                if let PosedShot::Health(change) = shot {
                    shatter
                        .struck
                        .push((shatter.fronts.len(), change.target, change.amount));
                }
            }
        }
        shatter
    }
}

/// The client's fronts of a capture: the reach and its segments' angle,
/// half width and height.
fn client_fronts(text: &str) -> Vec<(f32, Vec<[f32; 3]>)> {
    let mut fronts: Vec<(f32, Vec<[f32; 3]>)> = Vec::new();
    for line in text.lines() {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let numbers = || rest.split(' ').map(|word| word.parse::<f32>().unwrap());
        match word {
            "step" => fronts.push((numbers().next().unwrap(), Vec::new())),
            "segment" => {
                let mut numbers = numbers();
                let segment = std::array::from_fn(|_| numbers.next().unwrap());
                fronts.last_mut().unwrap().1.push(segment);
            }
            _ => {}
        }
    }
    fronts
}

fn same_fronts(ours: &[WaveFront], client: &str) {
    let client = client_fronts(client);
    // The capture may miss the wave's last steps.
    assert!(ours.len() >= client.len(), "{} steps", ours.len());
    for (ours, (reach, theirs)) in ours.iter().zip(&client) {
        assert!((ours.reach - reach).abs() < 1e-4, "{} {reach}", ours.reach);
        // His facing may read as half a turn to the left or to the right.
        let turns = theirs.first().zip(ours.front.segments().first());
        let turns = turns.map_or(0.0, |(theirs, ours)| {
            ((theirs[0] - ours.angle) / std::f32::consts::TAU).round() * std::f32::consts::TAU
        });
        let segments: Vec<[f32; 3]> = ours
            .front
            .segments()
            .iter()
            .map(|segment| [segment.angle + turns, segment.half, segment.height])
            .collect();
        assert!(
            segments.len() == theirs.len()
                && segments
                    .iter()
                    .flatten()
                    .zip(theirs.iter().flatten())
                    .all(|(a, b)| (a - b).abs() < 2e-3),
            "at {reach} m: {segments:?}, the client's {theirs:?}"
        );
    }
}

/// Up the ramp by the first arch (0.02 m to 3 m): the front follows the
/// client's step for step, and strikes the Roadhog on the ramp and the Zarya
/// at its top once each for 50.
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn reinhardts_earthshatter_climbs_a_ramp_as_his_client_saw_it() {
    const YAW: i32 = 16384;
    let mut reinhardt = Player::on_hanamura(REINHARDT, [23.0, 0.02, -20.5], YAW);
    let shatter = reinhardt.earthshatter(
        YAW,
        &[
            body(ENEMY, 1, [30.0, 1.613_281_25, -20.5], WIDE),
            body(ENEMY + 1, 1, [34.5, 3.0, -20.5], SLIM),
            // An ally on the way, and an enemy behind him.
            body(ENEMY + 2, 0, [28.0, 0.62, -20.5], SLIM),
            body(ENEMY + 3, 1, [19.0, 0.02, -20.5], SLIM),
        ],
    );
    same_fronts(
        &shatter.fronts,
        include_str!("../../../../../physics/fixtures/earthshatter_ramp.txt"),
    );
    // 20 m at 40 m/s: 31 steps of 0.64 m; the 32nd is at the radius and ends
    // the wave.
    assert_eq!(shatter.fronts.len(), 31);
    // The client's own hit passes: at 6.4 m and at 11.52 m.
    assert_eq!(shatter.struck, [(10, ENEMY, 50.0), (18, ENEMY + 1, 50.0)]);
}

/// Over a 2 m ledge: the front falls down it and goes on below, and the
/// Zarya who stands there is struck. The Roadhog at the wave's middle,
/// 3 m ahead, takes the 250 of the slam and not the wave's 50.
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn reinhardts_earthshatter_falls_down_a_ledge_as_his_client_saw_it() {
    const YAW: i32 = -32768;
    let mut reinhardt = Player::on_hanamura(REINHARDT, [20.0, 0.02, -26.0], YAW);
    let shatter = reinhardt.earthshatter(
        YAW,
        &[
            body(ENEMY, 1, [20.0, 0.0, -29.0], WIDE),
            body(ENEMY + 1, 1, [20.0, -1.978_515_625, -34.0], SLIM),
        ],
    );
    same_fronts(
        &shatter.fronts,
        include_str!("../../../../../physics/fixtures/earthshatter_ledge.txt"),
    );
    let hits: Vec<(u32, f64)> = shatter
        .struck
        .iter()
        .map(|&(_, target, amount)| (target, amount))
        .collect();
    assert_eq!(hits, [(ENEMY, 250.0), (ENEMY + 1, 50.0)]);
}

/// On flat ground, an enemy's barrier across the wave stops it: the enemy
/// before it is struck, the one behind it isn't. An ally's barrier is
/// passed.
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn an_enemys_barrier_stops_reinhardts_earthshatter() {
    const FEET: [f64; 3] = [24.0, 0.02, -7.0];
    let bodies = [
        // 2.42 m from the slam's point, 3 m ahead of him: past its 1.75 m,
        // so only the wave strikes her.
        body(ENEMY, 1, [25.5, 0.0, -2.1], SLIM),
        body(ENEMY + 1, 1, [24.0, 0.0, 4.0], WIDE),
    ];
    let hits = |team: u8| {
        let mut reinhardt = Player::on_hanamura(REINHARDT, FEET, 0);
        let filter = reinhardt.scene.spawn_geometry().query_filter_bits(BARRIER)
            | crate::scene::team_bit(team).unwrap();
        reinhardt.world.set_surroundings(&Arc::new(Surroundings {
            actors: vec![ModelActor {
                entity: 0x8f00_0000,
                definition: BARRIER,
                party: ENEMY + 5,
                team: team.into(),
                filter,
                tags: Some(BTreeSet::from([BARRIER_TAG])),
                // Facing him, 6 m ahead.
                frame: ContactFrame {
                    translation: [24.0, 1.5, -1.0],
                    rotation: [0.0, 1.0, 0.0, 0.0],
                },
            }],
            trails: Vec::new(),
        }));
        let shatter = reinhardt.earthshatter(0, &bodies);
        let struck: Vec<(u32, f64)> = shatter
            .struck
            .iter()
            .map(|&(_, target, amount)| (target, amount))
            .collect();
        struck
    };
    assert_eq!(hits(1), [(ENEMY, 50.0)]);
    assert_eq!(hits(0), [(ENEMY, 50.0), (ENEMY + 1, 50.0)]);
}

/// Each sweep of the client's fronts on the ramp and the ledge meets the
/// map where it did in the client.
#[test]
#[ignore = "requires the derived 104319 data and the Hanamura collision"]
fn hanamura_answers_earthshatters_sweeps_as_in_the_client() {
    const PROFILE: u64 = 0x0690_0000_0000_012d;
    let reinhardt = Player::on_hanamura(REINHARDT, [24.0, 0.02, -7.0], 0);
    let map = reinhardt.scene.map_rays();
    let mut wrong = Vec::new();
    let mut casts = 0;
    for text in [
        include_str!("../../../../../physics/fixtures/earthshatter_ramp.txt"),
        include_str!("../../../../../physics/fixtures/earthshatter_ledge.txt"),
    ] {
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            let Some(cast) = line.strip_prefix("cast ") else {
                continue;
            };
            let numbers = |text: &str| -> Vec<f32> {
                text.split(' ').map(|word| word.parse().unwrap()).collect()
            };
            let cast = numbers(cast);
            let (vectors, _) = cast.as_chunks::<3>();
            let theirs = lines.next().unwrap();
            // The front takes only the height of a sweep down
            // (0x7FF789BC296C). A flat face on a flat floor meets it all at
            // once: on 3 of these sweeps the client names another point of it.
            let down = vectors[0][0] == vectors[1][0] && vectors[0][2] == vectors[1][2];
            let ours = map
                .hull_cast(&HullCast {
                    start: vectors[0],
                    end: vectors[1],
                    points: &vectors[2..],
                    radius: 0.01,
                    profile: Some(PROFILE),
                    actors: &[],
                    admit: &|_| Admission::Meets { hostile: true },
                })
                .unwrap();
            let same = match (ours, theirs.strip_prefix("hit ").map(numbers)) {
                (None, None) => true,
                (Some(ours), Some(theirs)) => ours
                    .point
                    .iter()
                    .chain(&ours.normal)
                    .chain([&ours.fraction])
                    .zip(&theirs)
                    .enumerate()
                    .filter(|(lane, _)| !down || !matches!(lane, 0 | 2))
                    .all(|(_, (a, b))| (a - b).abs() < 1e-4),
                _ => false,
            };
            casts += 1;
            if !same {
                wrong.push(format!("{line}\n  {theirs}\n  {ours:?}"));
            }
        }
    }
    assert!(casts > 900);
    assert!(
        wrong.is_empty(),
        "{} of {casts}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
