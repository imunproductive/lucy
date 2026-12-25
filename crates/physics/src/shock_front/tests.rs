use super::*;

/// The casts the client made and what they met, in its order.
struct Replay<'a> {
    lines: std::iter::Peekable<std::str::Lines<'a>>,
    casts: usize,
}

fn numbers(text: &str) -> Vec<f32> {
    text.split_whitespace()
        .map(|word| word.parse().unwrap())
        .collect()
}

fn vector(values: &[f32]) -> Vec3 {
    [values[0], values[1], values[2]]
}

fn close(ours: &[f32], theirs: &[f32], what: &str) {
    assert_eq!(ours.len(), theirs.len(), "{what}");
    for (a, b) in ours.iter().zip(theirs) {
        assert!(
            (a - b).abs() <= 2e-5,
            "{what}: {ours:?}, the client's {theirs:?}"
        );
    }
}

impl Replay<'_> {
    fn take(&mut self, word: &str) -> Option<Vec<f32>> {
        let line = self.lines.peek()?.strip_prefix(word)?;
        let values = numbers(line);
        self.lines.next();
        Some(values)
    }
}

impl FrontScene for Replay<'_> {
    type Error = std::convert::Infallible;

    fn cast(&mut self, cast: &FrontCast<'_>) -> Result<Option<FrontHit>, Self::Error> {
        self.casts += 1;
        let what = format!("cast {}", self.casts);
        let theirs = self
            .take("cast ")
            .unwrap_or_else(|| panic!("{what}: {cast:?}, the client casts no more"));
        let ours: Vec<f32> = [cast.start, cast.end]
            .iter()
            .chain(cast.points)
            .flatten()
            .copied()
            .collect();
        close(&ours, &theirs, &what);
        if self.take("none").is_some() {
            return Ok(None);
        }
        let hit = self.take("hit ").expect("a cast's result");
        Ok(Some(FrontHit {
            point: vector(&hit),
            normal: vector(&hit[3..]),
            fraction: hit[6],
            entity: hit[7] as u32,
            obstacle: Obstacle {
                barrier: hit[7] != 0.0,
                ..Obstacle::default()
            },
        }))
    }
}

/// The front makes the client's casts, given their results, and stands
/// after every step where the client's does.
fn replayed(text: &str) -> usize {
    let mut replay = Replay {
        lines: text.lines().peekable(),
        casts: 0,
    };
    while replay.lines.next_if(|line| line.starts_with('#')).is_some() {}
    let start = replay.take("wave ").unwrap();
    let wave = Wave {
        centre: vector(&start),
        angle: 50.0,
        stride: 0.64,
        climb: 1.75,
        drop: 1.75,
    };
    // Half a turn in radians is a little over 180 degrees.
    let degrees = start[3].to_degrees().min(180.0);
    let mut front = Front::new(&wave, degrees, false);
    while let Some(reach) = replay.take("step ") {
        front.step(&wave, reach[0], &mut replay).unwrap();
        let ours: Vec<f32> = front
            .segments()
            .iter()
            .flat_map(|part| {
                [
                    part.angle,
                    part.half,
                    part.height,
                    part.from,
                    part.low,
                    part.high,
                    part.marked,
                    part.reference,
                    f32::from(u8::from(part.payload)),
                ]
            })
            .collect();
        let theirs: Vec<f32> = std::iter::from_fn(|| replay.take("segment "))
            .flatten()
            .collect();
        close(&ours, &theirs, &format!("the front at {}", reach[0]));
    }
    assert_eq!(replay.lines.next(), None);
    replay.casts
}

#[test]
fn the_front_climbs_a_ramp_as_the_clients() {
    assert!(replayed(include_str!("../../fixtures/earthshatter_ramp.txt")) > 300);
}

#[test]
fn the_front_falls_down_a_ledge_and_splits_as_the_clients() {
    assert!(replayed(include_str!("../../fixtures/earthshatter_ledge.txt")) > 400);
}

#[test]
fn a_barrier_cuts_the_front_as_the_clients() {
    assert!(replayed(include_str!("../../fixtures/earthshatter_barrier.txt")) > 80);
}
