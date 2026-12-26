use super::*;
use crate::{match_flow::CONTROL, mode_rules_data::fixture};
use lucy_content::maps::ObjectiveKind;

/// The rates 1.74's mode graphs send (`mode_graph_values` pins them to the
/// install): Control, Elimination.
pub(crate) const CONTROL_RATES: CaptureRates = CaptureRates {
    capture: [0.125, 0.1875, 0.25],
    decay: [0.125, 0.1875, 0.25],
    decay_delay: 5.0,
};
pub(crate) const ELIMINATION_RATES: CaptureRates = CaptureRates {
    capture: [1.0 / 3.0; 3],
    decay: [1.0 / 3.0; 3],
    decay_delay: 2.0,
};

const STEP: f64 = 1.0 / 60.0;

fn objective(position: [f64; 3]) -> MapObjective {
    MapObjective {
        kind: ObjectiveKind::Point,
        order: 0,
        name: Some("Point A".into()),
        placeable: 1,
        position,
    }
}

/// A yaw of `degrees` about the vertical axis.
fn yaw(degrees: f64) -> [f64; 4] {
    let half = degrees.to_radians() / 2.0;
    [0.0, half.sin(), 0.0, half.cos()]
}

/// A point at the origin with a 16 × 10 × 16 m box and base times.
pub(crate) fn point_data(capture: f64, decay: f64) -> PointData {
    PointData {
        placeable: 1,
        position: [0.0; 3],
        capture,
        decay,
        boxes: vec![CaptureBox {
            centre: [0.0, 4.0, 0.0],
            half: [8.0, 5.0, 8.0],
            rotation: yaw(0.0),
        }],
    }
}

fn run(seconds: f64, mut step: impl FnMut() -> bool) -> Option<f64> {
    let mut elapsed = 0.0;
    while elapsed < seconds {
        elapsed += STEP;
        if step() {
            return Some(elapsed);
        }
    }
    None
}

fn on(attackers: usize, defenders: usize) -> Presence {
    Presence {
        attackers,
        defenders,
    }
}

fn close(actual: f64, expected: f64, within: f64) {
    assert!(
        (actual - expected).abs() <= within,
        "{actual}, expected {expected}"
    );
}

/// A rotated box holds what lies within its half extents along its own
/// axes: a box 10 m long on x and 2 m deep on z, turned 90° about the
/// vertical, reaches 10 m along z and 2 m along x.
#[test]
fn a_rotated_box_contains_along_its_own_axes() {
    let area = CaptureBox {
        centre: [100.0, 5.0, -50.0],
        half: [10.0, 3.0, 2.0],
        rotation: yaw(90.0),
    };
    let at = |x: f64, y: f64, z: f64| area.contains([100.0 + x, 5.0 + y, -50.0 + z]);
    assert!(at(0.0, 0.0, 0.0));
    assert!(at(0.0, 0.0, 9.9) && at(0.0, 0.0, -9.9));
    assert!(at(1.9, 0.0, 0.0) && at(-1.9, 2.9, 0.0) && at(0.0, -2.9, 0.0));
    assert!(!at(2.1, 0.0, 0.0), "2 m deep along x once turned");
    assert!(!at(0.0, 0.0, 10.1));
    assert!(!at(0.0, 3.1, 0.0) && !at(0.0, -3.1, 0.0));
    // At 45° the corner direction is 10 m out along the box's long axis.
    let diagonal = CaptureBox {
        rotation: yaw(45.0),
        ..area
    };
    let along = std::f64::consts::FRAC_1_SQRT_2 * 9.9;
    assert!(diagonal.contains([100.0 + along, 5.0, -50.0 - along]));
    assert!(!diagonal.contains([100.0 + along, 5.0, -50.0 + along]));
}

/// A point's area is the union of its boxes.
#[test]
fn areas_count_alive_players_inside_by_side() {
    let area = Area::Boxes(vec![
        CaptureBox {
            centre: [0.0, 2.0, 0.0],
            half: [5.0, 2.0, 5.0],
            rotation: yaw(0.0),
        },
        // An upper deck over one side.
        CaptureBox {
            centre: [4.0, 6.0, 0.0],
            half: [2.0, 2.0, 2.0],
            rotation: yaw(0.0),
        },
    ]);
    let player = |slot, team, position| Participant {
        slot,
        team,
        position,
    };
    let players = [
        player(0, 1, Some([4.0, 0.5, 4.0])),
        player(1, 1, Some([4.0, 7.0, 1.0])),
        player(2, 1, Some([0.0, 7.0, 0.0])),
        player(3, 0, Some([-4.9, 3.9, 0.0])),
        player(4, 0, None),
        player(5, 0, Some([5.1, 0.5, 0.0])),
    ];
    assert_eq!(area.presence(&players, 1), on(2, 1));
    assert_eq!(area.presence(&players, 0), on(1, 2));
}

#[test]
fn control_unlocks_captures_scores_and_holds_at_99_while_contested() {
    let point_at = [0.0; 3];
    let control = fixture(CONTROL).control;
    let data = point_data(1.0, 1.0);
    let mut point = ControlPoint::new(&objective(point_at), &data, 30.0, CONTROL_RATES, control);
    let blue = Participant {
        slot: 0,
        team: 0,
        position: Some(point_at),
    };
    let red = Participant {
        slot: 1,
        team: 1,
        position: Some(point_at),
    };
    run(29.0, || point.step(STEP, 1.0, &[blue]).is_some());
    assert!(point.locked());
    run(1.0 + 7.9, || point.step(STEP, 1.0, &[blue]).is_some());
    assert_eq!(point.owner(), None, "8 s with one player");
    run(0.2, || point.step(STEP, 1.0, &[blue]).is_some());
    assert_eq!(point.owner(), Some(0));
    // 118.8 s more takes blue to 99%, held there while red contests.
    let won = run(200.0, || point.step(STEP, 1.0, &[blue, red]).is_some());
    assert!(won.is_none());
    assert_eq!(point.percent(0), 99.0);
    assert!(point.contested(&[blue, red]));
    // Red alone takes it in 8 s; blue keeps its 99%.
    run(8.1, || point.step(STEP, 1.0, &[red]).is_some());
    assert_eq!(point.owner(), Some(1));
    assert_eq!(point.percent(0), 99.0);
    let won = run(121.0, || point.step(STEP, 1.0, &[red]).is_some()).unwrap();
    close(won, 120.0, 0.5);
    assert_eq!(point.percent(1), 100.0);
}

/// The score rate and the overtime hold are the rules'.
#[test]
fn control_scores_at_the_rate_and_holds_at_the_percentage_it_is_given() {
    let scoring = ControlScoring {
        percent_per_second: 2.0,
        hold_at: 90.0,
    };
    let data = point_data(1.0, 1.0);
    let mut point = ControlPoint::new(&objective([0.0; 3]), &data, 0.0, CONTROL_RATES, scoring);
    let blue = Participant {
        slot: 0,
        team: 0,
        position: Some([0.0; 3]),
    };
    let red = Participant { team: 1, ..blue };
    run(8.0 + STEP, || point.step(STEP, 1.0, &[blue]).is_some());
    assert_eq!(point.owner(), Some(0));
    run(10.0, || point.step(STEP, 1.0, &[blue]).is_some());
    close(point.percent(0), 20.0, 0.2);
    run(60.0, || point.step(STEP, 1.0, &[blue, red]).is_some());
    assert_eq!(point.percent(0), 90.0);
}

#[test]
fn control_capture_time_follows_the_player_count() {
    let point_at = [0.0; 3];
    let data = point_data(1.0, 1.0);
    for (players, seconds) in [(1, 8.0), (2, 16.0 / 3.0), (3, 4.0), (4, 4.0)] {
        let control = fixture(CONTROL).control;
        let mut point = ControlPoint::new(&objective(point_at), &data, 0.0, CONTROL_RATES, control);
        let team: Vec<_> = (0..players)
            .map(|slot| Participant {
                slot,
                team: 0,
                position: Some(point_at),
            })
            .collect();
        run(seconds - 0.1, || point.step(STEP, 1.0, &team).is_some());
        assert_eq!(point.owner(), None, "{players} players");
        run(0.2, || point.step(STEP, 1.0, &team).is_some());
        assert_eq!(point.owner(), Some(0), "{players} players");
    }
}

/// 0E8E on a Control point: an unfinished capture decays to 0 once its
/// team has been off the point for 5 s, at once when the other team stands
/// on a neutral point, which it takes only once the decay is over.
#[test]
fn an_unfinished_control_capture_decays_to_zero() {
    let control = fixture(CONTROL).control;
    let data = point_data(1.0, 1.0);
    let fresh = || ControlPoint::new(&objective([0.0; 3]), &data, 0.0, CONTROL_RATES, control);
    let blue = Participant {
        slot: 0,
        team: 0,
        position: Some([0.0; 3]),
    };
    let red = Participant {
        slot: 1,
        team: 1,
        ..blue
    };
    // Blue takes 50% in 4 s, steps off: 5 s later it falls in 8 s per 100%.
    let mut point = fresh();
    run(4.0, || point.step(STEP, 1.0, &[blue]).is_some());
    run(4.9 + 3.9, || point.step(STEP, 1.0, &[]).is_some());
    run(4.0, || point.step(STEP, 1.0, &[blue]).is_some());
    assert_eq!(point.owner(), None, "the decay took about half");
    let took = run(10.0, || {
        point.step(STEP, 1.0, &[blue]);
        point.owner().is_some()
    })
    .unwrap();
    assert!(took > 3.0 && took < 4.5, "{took}");
    // Red on a neutral point blue half took: 4 s of decay, then its own 8 s.
    let mut point = fresh();
    run(4.0, || point.step(STEP, 1.0, &[blue]).is_some());
    let took = run(20.0, || {
        point.step(STEP, 1.0, &[red]);
        point.owner().is_some()
    })
    .unwrap();
    close(took, 12.0, 0.1);
    assert_eq!(point.owner(), Some(1));
}

/// Elimination's point: 3 s for one player or many (0D0B's single rate).
#[test]
fn the_elimination_point_takes_three_seconds() {
    let data = point_data(1.0, 1.0);
    for players in [1, 3] {
        let mut point = ControlPoint::tiebreak(&data, ELIMINATION_RATES, 0.0);
        let team: Vec<_> = (0..players)
            .map(|slot| Participant {
                slot,
                team: 1,
                position: Some([1.0, 0.0, 1.0]),
            })
            .collect();
        let took = run(10.0, || {
            point.step(STEP, 1.0, &team);
            point.owner().is_some()
        })
        .unwrap();
        close(took, 3.0, 2.0 * STEP);
    }
}
