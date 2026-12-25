//! Native-server Recall health policy, separate from graph healing.
//!
//! [INFERENCE: native server, no retail capture] The server's policy:
//! keep this body's own Vitals total on actual movement-frame times; at
//! Recall restore an older larger total, never lower health. Retention is
//! authored by CF950CB5, and #7125 supplies the authored lookback. The
//! graph's #1932-before/#7109-after reads remain the statistics path.
use super::*;
use lucy_physics::mover::{MoveKey, recorder::Recording};
use std::collections::VecDeque;

#[derive(Clone, Copy)]
struct HealthSample {
    at: u64,
    total: f64,
}

pub(super) struct RecallVitals {
    key: MoveKey,
    retention_ms: u64,
    discontinuity: Option<u32>,
    last_frame: Option<u32>,
    samples: VecDeque<HealthSample>,
}

impl RecallVitals {
    fn new(key: MoveKey, config: Recording) -> Self {
        Self {
            key,
            retention_ms: f64::from(config.seconds * 1000.0).round().max(0.0) as u64,
            discontinuity: None,
            last_frame: None,
            samples: VecDeque::new(),
        }
    }

    fn record(&mut self, movement: Movement, total: f64) {
        let Some(frame) = movement.frame else { return };
        if self.last_frame.is_some_and(|last| frame < last) {
            return;
        }
        let discontinuity = movement.discontinuity;
        if self.discontinuity != Some(discontinuity) || movement.flags & 0x2000 != 0 {
            self.samples.clear();
        }
        self.discontinuity = Some(discontinuity);
        self.last_frame = Some(frame);
        let at = u64::from(frame) * FRAME_MS;
        if let Some(last) = self.samples.back_mut() {
            if last.at == at {
                last.total = total;
            } else if last.total != total {
                self.samples.push_back(HealthSample { at, total });
            }
        } else {
            self.samples.push_back(HealthSample { at, total });
        }
        // Piecewise-constant health needs one predecessor of the authored
        // retention boundary. At most one entry per actual command frame
        // can survive; repeated changes in one frame overwrite that entry.
        let cutoff = at.saturating_sub(self.retention_ms);
        while self
            .samples
            .get(1)
            .is_some_and(|sample| sample.at <= cutoff)
        {
            self.samples.pop_front();
        }
    }

    fn before(&self, frame: u32, seconds: f32) -> Option<f64> {
        let lookback = f64::from(seconds * 1000.0).round().max(0.0) as u64;
        let at = (u64::from(frame) * FRAME_MS).saturating_sub(lookback);
        self.samples
            .iter()
            .rev()
            .find(|sample| sample.at <= at)
            .or_else(|| self.samples.front())
            .map(|sample| sample.total)
    }

    fn restore(&self, frame: u32, seconds: f32, vitals: &mut Vitals) -> f64 {
        let Some(older) = self.before(frame, seconds) else {
            return 0.0;
        };
        // [INFERENCE: native server, no retail capture] Restore only a
        // larger historical total, through the existing pool/heal path.
        vitals.heal((older - vitals.total()).max(0.0))
    }
}

impl PlayerBodyRuntime {
    pub(super) fn record_recall_health(&mut self) {
        if let Some(history) = &mut self.recall_vitals {
            history.record(self.world.movement, self.world.vitals.total());
        }
    }

    pub(super) fn apply_recall_health_motions(&mut self, mover: &Mover) -> io::Result<()> {
        enum Action {
            Start(MoveKey, Recording),
            Stop(MoveKey),
            Rewind(MoveKey, f32),
            Other,
        }
        let mut index = 0;
        while index < self.component.pending_motions().len() {
            let action = match &self.component.pending_motions()[index] {
                Motion::Record { key, config } => Action::Start(*key, *config),
                Motion::EndRecord { key } => Action::Stop(*key),
                Motion::Rewind { key, config } => Action::Rewind(*key, config.seconds),
                _ => Action::Other,
            };
            index += 1;
            match action {
                Action::Start(key, config) => {
                    // As long as the recorder it stands beside: it goes on
                    // when the same state begins again.
                    match &mut self.recall_vitals {
                        Some(history) if history.key.same_state(key) => history.key = key,
                        history => *history = Some(RecallVitals::new(key, config)),
                    }
                    self.record_recall_health();
                }
                Action::Stop(key)
                    if self
                        .recall_vitals
                        .as_ref()
                        .is_some_and(|history| history.key == key) =>
                {
                    self.recall_vitals = None;
                }
                Action::Rewind(key, seconds) => {
                    if !mover
                        .recorder()
                        .is_some_and(|recorder| recorder.samples().len() >= 2)
                    {
                        continue;
                    }
                    let Some(frame) = self.world.movement.frame else {
                        continue;
                    };
                    let given = self
                        .recall_vitals
                        .as_ref()
                        .filter(|history| history.key == key)
                        .map_or(0.0, |history| {
                            history.restore(frame, seconds, &mut self.world.vitals)
                        });
                    if given > 0.0 {
                        self.health_changed()?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movement(frame: u32) -> Movement {
        Movement {
            frame: Some(frame),
            ..Movement::default()
        }
    }
    fn history() -> RecallVitals {
        RecallVitals::new(
            MoveKey {
                instance: 1,
                raw_state: 4,
                node_rid: 5,
                activation: 1,
            },
            Recording {
                seconds: 10.0,
                rate: 10.0,
            },
        )
    }

    #[test]
    fn recall_restores_damage_inside_the_authored_window_but_never_undoes_healing() {
        let source = lucy_script::vitals::Death {
            time: 3.6,
            frame: 225,
            killer: 99,
        };
        let mut vitals = Vitals::new(150.0, 0.0, 0.0);
        let mut damaged = history();
        damaged.record(movement(100), vitals.total());
        vitals.damage(70.0, source);
        damaged.record(movement(225), vitals.total());
        assert_eq!(damaged.restore(350, 3.0, &mut vitals), 70.0);
        assert_eq!(vitals.total(), 150.0);
        assert!(vitals.has_changed());
        let mut healed = history();
        vitals.damage(70.0, source);
        healed.record(movement(100), vitals.total());
        vitals.heal(70.0);
        healed.record(movement(225), vitals.total());
        assert_eq!(healed.restore(350, 3.0, &mut vitals), 0.0);
        assert_eq!(vitals.total(), 150.0);
    }

    #[test]
    fn recall_health_uses_exact_frame_boundaries_and_bounded_real_history() {
        let mut history = history();
        for frame in 0..=1000 {
            history.record(movement(frame), f64::from(frame & 1));
        }
        // 10 seconds / 16 ms = exactly 625 intervals and 626 states.
        assert_eq!(history.samples.len(), 626);
        assert_eq!(history.before(1000, 3.0), Some(0.0)); // 13000 ms lies after frame812.
        let same = history.samples.len();
        history.record(movement(1000), 17.0);
        assert_eq!(history.samples.len(), same);
        assert_eq!(history.before(1000, 0.0), Some(17.0));
        let mut discontinuous = movement(1001);
        discontinuous.discontinuity = 1;
        history.record(discontinuous, 23.0);
        assert_eq!(history.samples.len(), 1);
        assert_eq!(history.before(1001, 3.0), Some(23.0));
    }
}
