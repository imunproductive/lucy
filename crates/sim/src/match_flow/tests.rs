use super::*;
use crate::{
    mode_rules_data::fixture,
    objective_data::PointData,
    objectives::{
        CaptureBox,
        tests::{CONTROL_RATES, ELIMINATION_RATES},
    },
};
use lucy_content::maps::MapObjective;

const STEP: f64 = 1.0 / 62.5;
const A: [f64; 3] = [100.0, 0.0, 0.0];
const B: [f64; 3] = [200.0, 0.0, 0.0];
const SPAWN: [f64; 3] = [0.0; 3];

/// The mode graphs' values in 104319; `mode_graph_values` pins them to the
/// install in a game-tier test.
const VALUES: ModeGraphValues = ModeGraphValues {
    sided_round_end: 11.6,
    control_round_end: 10.9,
    elimination_round_end: 2.3,
    control_capture: CONTROL_RATES,
    elimination_capture: ELIMINATION_RATES,
};

fn objective(
    kind: ObjectiveKind,
    order: u32,
    name: Option<&str>,
    position: [f64; 3],
) -> MapObjective {
    MapObjective {
        kind,
        order,
        name: name.map(Into::into),
        placeable: 100 + order,
        position,
    }
}

fn map(mode: u64, objectives: Vec<MapObjective>) -> GameMap {
    GameMap {
        name: "Fixture".into(),
        mode_guid: mode,
        team_sizes: vec![6, 6],
        objectives,
        ..GameMap::practice_range()
    }
}

/// The objective data of a fixture map, like the install's: each Control
/// point a 16 × 10 × 16 m box over its position, 1 s at Control's rates;
/// an Elimination map has its point at its spawn.
fn objectives(map: &GameMap) -> Arc<MapObjectives> {
    let point = |placeable: u32, position: [f64; 3]| PointData {
        placeable,
        position,
        capture: 1.0,
        decay: 1.0,
        boxes: vec![CaptureBox {
            centre: [position[0], position[1] + 4.0, position[2]],
            half: [8.0, 5.0, 8.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        }],
    };
    let mut data = MapObjectives::default();
    for objective in map.objectives_of(ObjectiveKind::ControlPoint) {
        data.points
            .push(point(objective.placeable, objective.position));
    }
    if Mode::of(map.mode_guid) == Some(Mode::Elimination) {
        data.points.push(point(900, map.spawns[0].position));
    }
    Arc::new(data)
}

/// The map's flow by the graph values, its mode's rules and its objective
/// data as the install has them.
fn new_flow(map: &GameMap, timers: Timers) -> Option<MatchFlow> {
    MatchFlow::new(map, VALUES, fixture(map.mode_guid), objectives(map), timers)
}

fn at(slot: usize, team: u8, position: [f64; 3]) -> Participant {
    Participant {
        slot,
        team,
        position: Some(position),
    }
}

/// Run until `until` holds for an event or `seconds` pass; the time it
/// took and every event on the way.
struct Run {
    flow: MatchFlow,
    elapsed: f64,
    events: Vec<(f64, FlowEvent)>,
}

impl Run {
    fn new(flow: MatchFlow) -> Self {
        Self {
            flow,
            elapsed: 0.0,
            events: Vec::new(),
        }
    }

    fn until(
        &mut self,
        seconds: f64,
        players: &[Participant],
        until: impl Fn(&FlowEvent) -> bool,
    ) -> Option<f64> {
        let start = self.elapsed;
        while self.elapsed - start < seconds {
            self.elapsed += STEP;
            let events = self.flow.advance(STEP, players);
            let hit = events.iter().any(&until);
            self.events
                .extend(events.into_iter().map(|event| (self.elapsed, event)));
            if hit {
                return Some(self.elapsed - start);
            }
        }
        None
    }

    fn phase(&mut self, seconds: f64, players: &[Participant], phase: Phase) -> f64 {
        self.until(seconds, players, |event| *event == FlowEvent::Phase(phase))
            .unwrap_or_else(|| panic!("no {phase:?} within {seconds} s"))
    }
}

fn close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 2.0 * STEP,
        "{actual} s, expected {expected} s"
    );
}

/// An Escort map: the payload at the origin, its checkpoints at A and B.
fn escort() -> GameMap {
    map(
        ESCORT,
        vec![
            objective(ObjectiveKind::Payload, 0, None, SPAWN),
            objective(ObjectiveKind::Checkpoint, 0, None, A),
            objective(ObjectiveKind::Checkpoint, 1, None, B),
        ],
    )
}

#[test]
fn modes_without_a_flow_or_their_objectives_get_none() {
    let none = |map: &GameMap| new_flow(map, Timers::default()).is_none();
    assert!(none(&GameMap::practice_range()));
    assert!(none(&map(CONTROL, Vec::new())));
    let mut skirmish = new_flow(&map(SKIRMISH, Vec::new()), Timers::default()).unwrap();
    assert_eq!(skirmish.mode(), Mode::Skirmish);
    // No assembly: Skirmish's round begins with the players (`0D76` sets
    // no phase).
    skirmish.start();
    assert_eq!(skirmish.phase(), Phase::Round);
    assert!(!skirmish.assembling());
    assert_eq!(Mode::of(ASSAULT_TEST), Some(Mode::Assault));
    assert_eq!(Mode::of(BOUNTY_HUNTER), Some(Mode::Deathmatch));
}

/// Assault, Escort and Hybrid play on their mode graph `0F4A` alone: their
/// flow, objectives or none, only follows the graph
/// ([`MatchFlow::follow`]); started, it stays waiting and plays nothing.
/// It takes the graph's phase, clock, attackers, overtime and the
/// objectives that fall. The graph's winner decides the match, and the
/// players go home only once the graph ends the game (`180A`'s
/// `STU_147B34C6` after the match end's cards), not on a timer.
#[test]
fn the_sided_flows_only_follow_their_mode_graph() {
    for mode in [ASSAULT, ESCORT, HYBRID] {
        let mut flow = new_flow(&map(mode, Vec::new()), Timers::default()).unwrap();
        assert!(flow.mode().graph_driven());
        flow.start();
        assert_eq!(flow.phase(), Phase::Waiting);
        assert!(flow.advance(600.0, &[at(0, 1, A)]).is_empty());
        assert_eq!(flow.attackers(), None);
        let state = MatchState {
            phase: Phase::Round,
            clock: 200.0,
            winner: None,
            attackers: Some(1),
            objective: 1,
            overtime: false,
            over: false,
        };
        assert_eq!(flow.follow(state), [FlowEvent::Phase(Phase::Round)]);
        assert_eq!((flow.clock(), flow.round()), (200.0, 1));
        assert_eq!(flow.attackers(), Some(1));
        let later = MatchState {
            clock: 0.0,
            objective: 2,
            overtime: true,
            ..state
        };
        assert_eq!(
            flow.follow(later),
            [FlowEvent::Overtime(true), FlowEvent::Objective(1)]
        );
        assert!(flow.in_overtime());
        let ended = MatchState {
            phase: Phase::MatchEnd,
            winner: Some(1),
            overtime: false,
            ..later
        };
        let events = flow.follow(ended);
        assert!(events.contains(&FlowEvent::MatchOver), "{events:?}");
        assert_eq!(flow.standing(0, 1), Some(Standing::Won));
        assert_eq!(flow.standing(0, 0), Some(Standing::Lost));
        for _ in 0..10_000 {
            assert!(flow.follow(ended).is_empty(), "the cards still show");
        }
        assert_eq!(
            flow.follow(MatchState {
                over: true,
                ..ended
            }),
            [FlowEvent::Finished]
        );
    }
}

/// Set Match Time (`08D8`, `017E` seconds) in a mode the flow drives:
/// the assembly's clock, then the round's; Set Match Time(3600) gives the
/// round 3599 s (the action's limit). Before the players are in, nothing.
#[test]
fn set_match_time_gives_the_phase_its_seconds() {
    let set = |seconds: f64| Variables::from([(SETUP_CLOCK, Value::Float(seconds))]);
    let mut run = Run::new(new_flow(&map(TEAM_DEATHMATCH, Vec::new()), Timers::default()).unwrap());
    run.flow.receive(SET_MATCH_TIME_MESSAGE, &set(1.0));
    run.flow.start();
    assert_eq!(run.flow.clock(), fixture(TEAM_DEATHMATCH).assemble);
    run.until(0.25, &[], |_| false);
    run.flow.receive(SET_MATCH_TIME_MESSAGE, &set(1.0));
    close(run.phase(2.0, &[], Phase::Round), 1.0);
    run.flow.receive(SET_MATCH_TIME_MESSAGE, &set(3600.0));
    assert_eq!(run.flow.clock(), 3599.0);
    // Another message to the mode entity leaves the clock.
    run.flow.receive(SETUP_MESSAGE, &set(5.0));
    assert_eq!(run.flow.clock(), 3599.0);
}

/// The dashboard's Declare Team Victory (`09A3` with team 1) while the
/// heroes assemble decides the match at once: its round ends, then the
/// match with the winner in `0695`. A later declaration changes nothing;
/// Declare Match Draw (team -1) on another match is a draw for both teams.
#[test]
fn a_declared_winner_or_draw_ends_the_match() {
    let declare = |team: i64| Variables::from([(DECLARED_TEAM, Value::Integer(team))]);
    let mut run = Run::new(new_flow(&control(), Timers::default()).unwrap());
    run.flow.receive(DECLARE_VICTORY_MESSAGE, &declare(1));
    run.flow.start();
    run.flow.receive(DECLARE_VICTORY_MESSAGE, &declare(1));
    run.flow.receive(DECLARE_VICTORY_MESSAGE, &declare(0));
    run.phase(60.0, &[], Phase::MatchEnd);
    assert_eq!(run.flow.standing(0, 1), Some(Standing::Won));
    assert_eq!(run.flow.standing(0, 0), Some(Standing::Lost));
    let winner = run.events.iter().find_map(|(_, event)| match event {
        FlowEvent::Message {
            message: MATCH_END_MESSAGE,
            parameters,
        } => Some(parameters[&WINNER].clone()),
        _ => None,
    });
    assert_eq!(winner, Some(Value::Integer(1)));

    let mut run = Run::new(new_flow(&control(), Timers::default()).unwrap());
    run.flow.start();
    run.flow.receive(DECLARE_VICTORY_MESSAGE, &declare(-1));
    run.phase(60.0, &[], Phase::MatchEnd);
    assert_eq!(run.flow.standing(0, 0), Some(Standing::Drew));
    assert_eq!(run.flow.standing(0, 1), Some(Standing::Drew));
}

/// Control at a tenth of the time: 3 s to assemble, the round in 15.8 s
/// (unlock 3 s, capture 0.8 s, 12 s of scoring).
#[test]
fn the_time_scale_shortens_every_timer_and_capture() {
    let mut run = Run::new(new_flow(&control(), Timers { scale: 0.1 }).unwrap());
    run.flow.start();
    close(run.phase(10.0, &[], Phase::Round), 3.0);
    let took = run
        .until(30.0, &[at(0, 0, A)], |event| {
            *event == FlowEvent::RoundOver(Some(0))
        })
        .unwrap();
    assert!((took - 15.8).abs() < 0.1, "{took}");
}

fn control() -> GameMap {
    map(
        CONTROL,
        vec![
            objective(ObjectiveKind::ControlPoint, 0, Some("A"), A),
            objective(ObjectiveKind::ControlPoint, 1, Some("B"), B),
        ],
    )
}

#[test]
fn control_is_best_of_three_on_the_stages_in_turn() {
    let mut run = Run::new(new_flow(&control(), Timers::default()).unwrap());
    run.flow.start();
    close(
        run.phase(40.0, &[], Phase::Round),
        fixture(CONTROL).assemble,
    );
    assert_eq!(run.flow.clock(), 0.0, "no round clock");
    assert_eq!(
        run.flow.variables()[&OBJECTIVE_NAME],
        Value::String("A".into())
    );
    // Unlock 30 s, capture 8 s, 120 s of scoring.
    let took = run
        .until(200.0, &[at(0, 0, A)], |event| {
            *event == FlowEvent::RoundOver(Some(0))
        })
        .unwrap();
    assert!((took - 158.0).abs() < 0.5, "{took}");
    // Control waits 10.9 s after a round (0EC2), not Assault's 11.6 s.
    close(run.phase(20.0, &[], Phase::Round), VALUES.control_round_end);
    assert_eq!(
        run.flow.variables()[&OBJECTIVE_NAME],
        Value::String("B".into())
    );
    run.until(200.0, &[at(0, 0, B)], |event| {
        *event == FlowEvent::MatchOver
    })
    .unwrap();
    assert_eq!(run.flow.team_score(0), 2);
    assert_eq!(run.flow.standing(5, 0), Some(Standing::Won));
}

/// The flow's timers and goals are its rules' (the install's, read by
/// `mode_rules_data`), not constants: other rules play another match.
#[test]
fn the_flow_plays_by_the_rules_it_is_given() {
    let mut control_rules = fixture(CONTROL);
    control_rules.assemble = 10.0;
    control_rules.control_unlock = 5.0;
    control_rules.control.percent_per_second = 10.0;
    control_rules.score_to_win = 1;
    let flow = MatchFlow::new(
        &control(),
        VALUES,
        control_rules,
        objectives(&control()),
        Timers::default(),
    );
    let mut run = Run::new(flow.unwrap());
    run.flow.start();
    close(run.phase(40.0, &[], Phase::Round), 10.0);
    // Unlock 5 s, capture 8 s, 10 s of scoring; one round wins.
    let took = run
        .until(200.0, &[at(0, 0, A)], |event| {
            *event == FlowEvent::MatchOver
        })
        .unwrap();
    assert!((took - 23.0).abs() < 0.5, "{took}");
}

/// Where the AI heroes go: the mode graph's objective where the map
/// places it (an Escort checkpoint), the Control stage of the round (the
/// next one's before it starts); nothing in a mode without an objective.
#[test]
fn the_objective_follows_the_round() {
    let mut flow = new_flow(&escort(), Timers::default()).unwrap();
    assert_eq!(flow.objective(), None);
    let state = |objective| MatchState {
        phase: Phase::Round,
        clock: 300.0,
        winner: None,
        attackers: Some(1),
        objective,
        overtime: false,
        over: false,
    };
    flow.follow(state(0));
    assert_eq!(flow.objective(), Some(A));
    flow.follow(state(1));
    assert_eq!(flow.objective(), Some(B));
    assert_eq!(
        flow.graph_target().map(|objective| objective.kind),
        Some(ObjectiveKind::Checkpoint)
    );
    // Past the last: the last.
    flow.follow(state(2));
    assert_eq!(flow.objective(), Some(B));

    let mut run = Run::new(new_flow(&control(), Timers::default()).unwrap());
    assert_eq!(run.flow.objective(), Some(A));
    run.flow.start();
    run.until(200.0, &[at(0, 0, A)], |event| {
        *event == FlowEvent::RoundOver(Some(0))
    })
    .unwrap();
    assert_eq!(run.flow.objective(), Some(A));
    run.phase(20.0, &[], Phase::Round);
    assert_eq!(run.flow.objective(), Some(B));

    let flow = new_flow(&map(DEATHMATCH, Vec::new()), Timers::default()).unwrap();
    assert_eq!(flow.objective(), None);
}

#[test]
fn control_overtime_holds_at_99_percent_while_contested() {
    let mut run = Run::new(new_flow(&control(), Timers::default()).unwrap());
    run.flow.start();
    run.phase(40.0, &[], Phase::Round);
    run.until(30.0 + 8.0 + 118.0, &[at(0, 0, A)], |_| false);
    let both = [at(0, 0, A), at(1, 1, A)];
    run.until(5.0, &both, |event| *event == FlowEvent::Overtime(true))
        .unwrap();
    assert!(run.flow.in_overtime());
    assert!(run.until(30.0, &both, |_| true).is_none());
    assert_eq!(run.flow.control_percent(0), Some(99.0));
}

#[test]
fn deathmatch_scores_final_blows_minus_own_deaths_and_the_top_four_win() {
    let mut flow = new_flow(&map(DEATHMATCH, Vec::new()), Timers::default()).unwrap();
    flow.start();
    let players: Vec<_> = (0..8).map(|slot| at(slot, 0, SPAWN)).collect();
    let mut run = Run::new(flow);
    run.phase(40.0, &players, Phase::Round);
    assert_eq!(run.flow.clock(), fixture(DEATHMATCH).round_time);
    run.flow.kill(Some((2, 0)), (3, 0));
    run.flow.kill(None, (2, 0));
    run.flow.kill(Some((4, 0)), (4, 0));
    assert_eq!(run.flow.player_score(2), 0);
    assert_eq!(run.flow.player_score(4), -1);
    for _ in 0..fixture(DEATHMATCH).score_to_win {
        run.flow.kill(Some((5, 0)), (6, 0));
    }
    run.flow.kill(Some((1, 0)), (6, 0));
    run.until(1.0, &players, |event| *event == FlowEvent::MatchOver)
        .unwrap();
    let won: Vec<usize> = (0..8)
        .filter(|&slot| run.flow.standing(slot, 0) == Some(Standing::Won))
        .collect();
    // 5 (20), 1 (1), then 0 and 2 (0) by slot; 4 (-1) is out.
    assert_eq!(won, [0, 1, 2, 5]);
}

#[test]
fn team_deathmatch_wins_at_thirty_or_compares_at_the_time_limit() {
    let players = [at(0, 0, SPAWN), at(1, 1, SPAWN)];
    let mut run = Run::new(new_flow(&map(TEAM_DEATHMATCH, Vec::new()), Timers::default()).unwrap());
    run.flow.start();
    run.phase(40.0, &players, Phase::Round);
    for _ in 0..fixture(TEAM_DEATHMATCH).score_to_win {
        run.flow.kill(Some((1, 1)), (0, 0));
    }
    run.flow.kill(Some((0, 0)), (0, 0));
    assert_eq!(run.flow.team_score(0), 0, "no point for an own kill");
    run.until(1.0, &players, |event| *event == FlowEvent::MatchOver)
        .unwrap();
    assert_eq!(run.flow.standing(0, 1), Some(Standing::Won));

    let mut run = Run::new(new_flow(&map(TEAM_DEATHMATCH, Vec::new()), Timers::default()).unwrap());
    run.flow.start();
    run.phase(40.0, &players, Phase::Round);
    run.flow.kill(Some((0, 0)), (1, 1));
    run.flow.kill(Some((1, 1)), (0, 0));
    let ended = run
        .until(700.0, &players, |event| *event == FlowEvent::MatchOver)
        .unwrap();
    close(ended, fixture(TEAM_DEATHMATCH).round_time);
    assert_eq!(run.flow.standing(0, 0), Some(Standing::Drew));
}

#[test]
fn elimination_rounds_go_to_the_last_team_standing_first_to_three() {
    let mut run = Run::new(new_flow(&map(ELIMINATION, Vec::new()), Timers::default()).unwrap());
    run.flow.start();
    let alive = [at(0, 0, SPAWN), at(1, 1, SPAWN)];
    let red_out = [
        at(0, 0, SPAWN),
        Participant {
            slot: 1,
            team: 1,
            position: None,
        },
    ];
    for round in 0..3 {
        run.phase(40.0, &red_out, Phase::Round);
        // Dead at the round's start is not out yet: no one respawned.
        assert!(run.until(1.0, &red_out, |_| true).is_none());
        assert!(!run.flow.respawns(), "no respawn within a round");
        run.until(1.0, &alive, |_| false);
        run.until(1.0, &red_out, |event| {
            *event == FlowEvent::RoundOver(Some(0))
        })
        .unwrap();
        assert_eq!(run.flow.team_score(0), round + 1);
        if round < 2 {
            // Elimination waits 2.3 s after a round (0D0B).
            close(
                run.phase(20.0, &alive, Phase::Assemble),
                VALUES.elimination_round_end,
            );
        }
    }
    assert_eq!(run.flow.standing(0, 0), Some(Standing::Won));
}

#[test]
fn an_elimination_round_still_on_after_its_time_is_a_draw() {
    let mut run = Run::new(new_flow(&map(ELIMINATION, Vec::new()), Timers::default()).unwrap());
    run.flow.start();
    let alive = [at(0, 0, SPAWN), at(1, 1, SPAWN)];
    run.phase(40.0, &alive, Phase::Round);
    let ended = run
        .until(200.0, &alive, |event| *event == FlowEvent::RoundOver(None))
        .unwrap();
    close(ended, fixture(ELIMINATION).round_time);
    assert_eq!(run.flow.team_score(0) + run.flow.team_score(1), 0);
}

/// The rooms follow the mode graph's objective and attackers (they move
/// forward as objectives fall and swap with the sides), or the Control
/// stage of the round (rule 60).
#[test]
fn spawn_rooms_follow_the_objective_and_swap_with_the_sides() {
    let room = |objective, attack| SpawnChoice::Objective { objective, attack };
    let mut flow = new_flow(&escort(), Timers::default()).unwrap();
    assert_eq!(flow.spawn_choice(0), SpawnChoice::First);
    let state = |attackers, objective| MatchState {
        phase: Phase::Round,
        clock: 300.0,
        winner: None,
        attackers: Some(attackers),
        objective,
        overtime: false,
        over: false,
    };
    flow.follow(state(1, 0));
    assert_eq!(flow.spawn_choice(1), room(0, true));
    assert_eq!(flow.spawn_choice(0), room(0, false));
    flow.follow(state(1, 1));
    assert_eq!(flow.spawn_choice(0), room(1, false));
    // The sides swap: team 0 attacks from objective 0's attack rooms.
    flow.follow(state(0, 0));
    assert_eq!(flow.spawn_choice(0), room(0, true));
    assert_eq!(flow.spawn_choice(1), room(0, false));

    let mut run = Run::new(new_flow(&control(), Timers::default()).unwrap());
    assert_eq!(run.flow.spawn_choice(0), SpawnChoice::Stage(0));
    run.flow.start();
    run.phase(40.0, &[], Phase::Round);
    run.until(200.0, &[at(0, 0, A)], |event| {
        *event == FlowEvent::RoundOver(Some(0))
    })
    .unwrap();
    run.phase(20.0, &[], Phase::Round);
    assert_eq!(run.flow.spawn_choice(1), SpawnChoice::Stage(1));
}

#[test]
fn an_elimination_point_unlocks_at_105_seconds_and_its_capture_wins() {
    let mut run = Run::new(new_flow(&map(ELIMINATION, Vec::new()), Timers::default()).unwrap());
    run.flow.start();
    // The fixture's one spawn point serves both teams: the point is there.
    let centre = GameMap::practice_range().spawns[0].position;
    let players = [at(0, 0, centre), at(1, 1, SPAWN)];
    run.phase(40.0, &players, Phase::Round);
    let won = run
        .until(200.0, &players, |event| {
            *event == FlowEvent::RoundOver(Some(0))
        })
        .unwrap();
    close(won, fixture(ELIMINATION).tiebreak + 3.0);
    assert_eq!(run.flow.team_score(0), 1);
    // Contested, it isn't taken: the round is a draw at 135 s.
    let contested = [at(0, 0, centre), at(1, 1, centre)];
    run.phase(40.0, &contested, Phase::Round);
    let drawn = run
        .until(200.0, &contested, |event| {
            matches!(event, FlowEvent::RoundOver(_))
        })
        .unwrap();
    close(drawn, fixture(ELIMINATION).round_time);
    assert!(
        run.events
            .iter()
            .any(|(_, event)| *event == FlowEvent::RoundOver(None))
    );
}
