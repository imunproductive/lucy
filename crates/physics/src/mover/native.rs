//! The common mover's ordered state rows, not one winner for the whole move.
//! B3E9F0/B3F640 insert ascending f32 priority (0.004 ties), start frame,
//! then packed instance/state identity. B4B1D0 visits every row per hook.
use super::*;

#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub key: MoveKey,
    pub priority: f32,
    pub start_frame: Option<u32>,
    /// B45560's exclusive stop frame; None uses the native MAX sentinel.
    pub end_frame: Option<u32>,
    pub params: &'a Behaviour,
}

pub(super) enum Run {
    MoveTo(move_to::Run),
    Path(path_walk::Walk),
    Turn(turn::Run),
    Hover(Hover),
    Rise(Rise),
    Wall(wall_climb::Run),
    Ledge(ledge::Run),
    Blink(blink::Blink),
    Flight(flight::Flight),
}

pub(super) struct Row {
    pub key: MoveKey,
    pub priority: f32,
    pub start_frame: u32,
    pub end_frame: Option<u32>,
    pub run: Run,
    /// B58FC0 stores the incoming handled flag at object+372.
    pub posture_claimed: bool,
}

fn same_native_identity(left: MoveKey, right: MoveKey) -> bool {
    left.instance == right.instance
        && left.node_rid == right.node_rid
        && left.activation == right.activation
}

impl Row {
    fn kind(&self) -> u8 {
        match self.run {
            Run::MoveTo(_) => 1,
            Run::Ledge(_) => 2,
            Run::Wall(_) => 3,
            Run::Blink(_) => 4,
            Run::Hover(_) => 6,
            Run::Turn(_) => 7,
            Run::Path(_) => 10,
            Run::Rise(_) => 13,
            Run::Flight(_) => 16,
        }
    }
    fn packed_key(&self) -> u64 {
        (u64::from(self.key.instance) << 48)
            | (u64::from(self.key.node_rid) << 32)
            | u64::from(self.key.activation)
    }
    fn before(&self, other: &Self) -> bool {
        if (self.priority - other.priority).abs() > wall_climb::LIMIT {
            self.priority < other.priority
        } else {
            (self.start_frame, self.packed_key()) < (other.start_frame, other.packed_key())
        }
    }
    fn start(
        request: Request<'_>,
        mover: &mut Mover,
        frame: u32,
    ) -> Result<Self, HullContactError> {
        let key = request.key;
        let run = match *request.params {
            Behaviour::MoveTo(params) => Run::MoveTo(move_to::Run::start(
                params,
                move_to::Body {
                    feet: mover.pose.position,
                    body: &mover.body,
                    base: &mover.base,
                    crouched: mover.posture.crouched(),
                },
            )?),
            Behaviour::PathWalk(params) => {
                Run::Path(path_walk::Walk::start(params, mover.pose.position))
            }
            Behaviour::Turn(params) => Run::Turn(turn::Run::start(params)),
            Behaviour::Hover(params) => Run::Hover(params),
            Behaviour::Rise(params) => Run::Rise(params),
            Behaviour::WallClimb(params) => Run::Wall(wall_climb::Run::start(params)),
            Behaviour::Ledge(params) => Run::Ledge(ledge::Run::start(params)),
            Behaviour::Flight(params) => Run::Flight(params),
        };
        Ok(Self {
            key,
            priority: request.priority,
            start_frame: request.start_frame.unwrap_or(frame),
            end_frame: request.end_frame,
            run,
            posture_claimed: false,
        })
    }
}

#[derive(Default)]
pub(super) struct Rows {
    pub rows: Vec<Row>,
    pub ends: Vec<(MoveKey, MoveEnd)>,
    pub move_to: move_to::Prediction,
    pub nav_path: path_walk::Prediction,
    pub wall: lucy_wire::entity::WallClimbRecord,
    pub move_to_present: bool,
    pub nav_present: bool,
    pub wall_present: bool,
    pub turn_present: bool,
    pub turn_rate: f32,
}

impl Rows {
    /// C3C810: priority0, packed identity at ownerF+1, stop at ownerF+2.
    /// Unlike state requests, an ACTION remains installed until that stop.
    pub fn blink(&mut self, key: MoveKey, start_frame: u32, config: blink::Blink) {
        let row = Row {
            key,
            priority: 0.0,
            start_frame,
            end_frame: Some(start_frame.wrapping_add(1)),
            run: Run::Blink(config),
            posture_claimed: false,
        };
        if let Some(index) = self
            .rows
            .iter()
            .position(|old| same_native_identity(old.key, key))
        {
            self.rows[index] = row;
        } else {
            self.insert(row);
        }
    }
    pub fn sync<'a>(
        &mut self,
        mover: &mut Mover,
        requests: impl Iterator<Item = Request<'a>> + Clone,
        frame: u32,
    ) -> Result<(), HullContactError> {
        self.ends.clear();
        for request in requests.clone() {
            if let Some(index) = self
                .rows
                .iter()
                .position(|row| same_native_identity(row.key, request.key))
            {
                let previous = &self.rows[index];
                let start_frame = request.start_frame.unwrap_or(previous.start_frame);
                if frame < start_frame && frame < request.end_frame.unwrap_or(u32::MAX) {
                    self.rows.remove(index);
                    continue;
                }
                if previous.kind() != request.params.kind() || previous.start_frame != start_frame {
                    // B3E9F0 only replaces an identical native identity:
                    // instance, compiled node RID, AND activation.
                    let row = Row::start(request, mover, frame)?;
                    if previous.start_frame == start_frame {
                        self.rows[index] = row;
                    } else {
                        self.rows.remove(index);
                        self.insert(row);
                    }
                } else {
                    let row = &mut self.rows[index];
                    match (&mut row.run, request.params) {
                        (Run::Rise(rise), Behaviour::Rise(params)) => *rise = *params,
                        (Run::Hover(hover), Behaviour::Hover(params)) => *hover = *params,
                        (Run::MoveTo(run), Behaviour::MoveTo(params)) => run.refresh(
                            *params,
                            move_to::Body {
                                feet: mover.pose.position,
                                body: &mover.body,
                                base: &mover.base,
                                crouched: mover.posture.crouched(),
                            },
                        )?,
                        _ => {}
                    }
                    row.priority = request.priority;
                    row.key = request.key;
                    row.end_frame = request.end_frame;
                }
            } else if frame >= request.start_frame.unwrap_or(frame)
                || frame >= request.end_frame.unwrap_or(u32::MAX)
            {
                self.insert(Row::start(request, mover, frame)?);
            }
        }
        // B4C9D0 invokes begin/end in the same forward row order before
        // making its active-row view. Ends must not be batched first:
        // a later ended row can clear a buffer an earlier active row uses.
        for row in &mut self.rows {
            let present = matches!(row.run, Run::Blink(_))
                || requests.clone().any(|request| {
                    same_native_identity(request.key, row.key)
                        && request.params.kind() == row.kind()
                });
            let held =
                present && frame >= row.start_frame && frame < row.end_frame.unwrap_or(u32::MAX);
            if held {
                match &mut row.run {
                    Run::MoveTo(run) if !self.move_to_present && run.flag() != 0 => {
                        run.begin_prediction(&mut self.move_to, mover.pose.position);
                        self.move_to_present = true;
                        if run.drives(&self.move_to) {
                            if mover.posture.flags & IN_AIR == 0 {
                                mover.posture.take_off();
                            }
                            mover.posture.air_ticks = 0;
                        }
                    }
                    Run::Path(_) if !self.nav_present => {
                        self.nav_present = true;
                        if mover.posture.flags & IN_AIR == 0 {
                            mover.posture.take_off();
                        }
                        mover.posture.air_ticks = 0;
                    }
                    Run::Ledge(_) => self.nav_present = true,
                    Run::Wall(_) if !self.wall_present => {
                        self.wall_present = true;
                        self.wall = lucy_wire::entity::WallClimbRecord {
                            phase: 1,
                            phase_frame: frame,
                            start_frame: frame,
                            ..Default::default()
                        };
                    }
                    Run::Turn(_) if !self.turn_present => {
                        self.turn_present = true;
                        self.turn_rate = 0.0;
                    }
                    _ => {}
                }
            } else if present && frame >= row.end_frame.unwrap_or(u32::MAX) {
                match &row.run {
                    Run::MoveTo(run) if self.move_to_present && run.flag() != 0 => {
                        mover.pose.velocity = run.let_go(mover.pose.velocity).map(snap);
                        self.move_to_present = false;
                        self.move_to.clear();
                    }
                    Run::Path(_) | Run::Ledge(_) if self.nav_present => {
                        self.nav_present = false;
                        self.nav_path.clear();
                    }
                    Run::Wall(_) if self.wall_present => {
                        if (2..=5).contains(&self.wall.phase) {
                            mover.posture.take_off();
                        }
                        self.wall_present = false;
                        self.wall = Default::default();
                    }
                    Run::Turn(_) => self.turn_present = false,
                    _ => {}
                }
            }
            // B4C090 runs entry+8 -> ACE860 -> the behavior's deleting
            // destructor (MoveTo B51F50, wall B520A0), not end slot5.
            // Those free owned memory without clearing prediction flags
            // or records, and without applying the ordinary exit clamp.
        }
        self.rows.retain(|row| {
            matches!(row.run, Run::Blink(_)) && frame < row.end_frame.unwrap_or(u32::MAX)
                || requests.clone().any(|request| {
                    same_native_identity(request.key, row.key)
                        && request.params.kind() == row.kind()
                        && frame >= row.start_frame
                        && frame < row.end_frame.unwrap_or(u32::MAX)
                })
        });
        self.ends.reserve(self.rows.len());
        Ok(())
    }
    fn insert(&mut self, row: Row) {
        // Do not use a total-order sort: native epsilon equality is not
        // transitive. Insertion is the operation performed by B3F640.
        let count = self.rows.len();
        let mut low = 0;
        let mut high = count.saturating_sub(1);
        while low < high {
            let middle = (low + high) / 2;
            if self.rows[middle].before(&row) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let index = if count > 0 && low == count - 1 && self.rows[low].before(&row) {
            count
        } else {
            low
        };
        self.rows.insert(index, row);
    }
    pub fn driving(&self) -> bool {
        self.move_to_present && self.rows.iter().any(|row|matches!(&row.run,Run::MoveTo(run) if run.flag()!=0 && run.drives(&self.move_to)))
    }
    pub fn wall_active(&self) -> bool {
        self.wall_present && (2..=5).contains(&self.wall.phase)
    }
    pub fn publish(&self, pose: &mut Movement) {
        pose.move_to = self.move_to_present.then(|| self.move_to.record());
        pose.nav_path = self.nav_present.then(|| self.nav_path.record());
        pose.wall_climb = self.wall_present.then_some(self.wall);
        pose.turn_rate = self.turn_present.then_some(self.turn_rate);
        pose.flags &= !(0x10 | 0x20 | 0x40 | 0x80);
        pose.flags |= (u32::from(self.move_to_present) * 0x10)
            | (u32::from(self.nav_present) * 0x20)
            | (u32::from(self.turn_present) * TURNING)
            | (u32::from(self.wall_present) * 0x80);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ordered_rows_use_float32_epsilon_start_frame_and_packed_state_identity() {
        let world = Arc::new(ContactWorld::new(vec![]).unwrap());
        let mut mover = Mover::new(MoverSettings::default(), world, [0.0; 3], 0, 0x18).unwrap();
        let params = Behaviour::WallClimb(wall_climb::WallClimb::default());
        let request = |instance, raw_state, node_rid, priority, start_frame| Request {
            key: MoveKey {
                instance,
                raw_state,
                node_rid,
                activation: 1,
            },
            priority,
            start_frame: Some(start_frame),
            end_frame: None,
            params: &params,
        };
        let requests = [
            request(1, 5, 5, 1.0, 9),
            request(2, 3, 3, 1.002, 8),
            request(1, 2, 2, 1.001, 8),
            request(1, 1, 100, 2.0, 1),
            request(1, 0, 0, 0.0, 100),
            request(1, 9, 1, 1.001, 8),
        ];
        let mut rows = Rows::default();
        rows.sync(&mut mover, requests.into_iter(), 100).unwrap();
        assert_eq!(
            rows.rows
                .iter()
                .map(|row| (row.key.instance, row.key.raw_state))
                .collect::<Vec<_>>(),
            [(1, 0), (1, 9), (1, 2), (2, 3), (1, 5), (1, 1)]
        );
        let allocation = rows.rows.as_ptr();
        let capacity = rows.rows.capacity();
        rows.sync(&mut mover, requests.into_iter().rev(), 101)
            .unwrap();
        assert_eq!(rows.rows.as_ptr(), allocation);
        assert_eq!(rows.rows.capacity(), capacity);
        assert_eq!(rows.rows[0].start_frame, 100);
    }
}

#[cfg(test)]
mod activation_tests {
    use super::*;
    #[test]
    fn reentry_keeps_activation_rows_and_distinguishes_destroy_from_scheduled_end() {
        let world = Arc::new(ContactWorld::new(vec![]).unwrap());
        let mut mover = Mover::new(MoverSettings::default(), world, [0.0; 3], 0, 0x18).unwrap();
        let params = Behaviour::WallClimb(wall_climb::WallClimb::default());
        let first = Request {
            key: MoveKey {
                instance: 1,
                raw_state: 3,
                node_rid: 9,
                activation: u32::from(u16::MAX),
            },
            priority: 2.0,
            start_frame: Some(1),
            end_frame: None,
            params: &params,
        };
        let mut rows = Rows::default();
        rows.sync(&mut mover, [first].into_iter(), 1).unwrap();
        rows.wall.phase = 4;
        rows.wall.identifier = 0x4ea;
        let next = Request {
            key: MoveKey {
                // The VM counter wraps at 16 bits before native-key widening.
                activation: u32::from(u16::MAX.wrapping_add(1)),
                ..first.key
            },
            start_frame: Some(2),
            ..first
        };
        rows.sync(&mut mover, [next].into_iter(), 2).unwrap();
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(rows.rows[0].key.activation, 0);
        assert_eq!(
            (rows.wall.phase, rows.wall.identifier, rows.wall.start_frame),
            (4, 0x4ea, 1)
        );

        // Reentry while an ordinary end is pending keeps both activation
        // identities. B45560's exclusive stop4 calls slot5 at frame4.
        let retired = Request {
            end_frame: Some(4),
            ..next
        };
        let again = Request {
            key: MoveKey {
                activation: 1,
                ..first.key
            },
            start_frame: Some(3),
            ..first
        };
        rows.wall.phase = 6;
        rows.wall.identifier = 0x4ea;
        rows.sync(&mut mover, [again, retired].into_iter(), 3)
            .unwrap();
        assert_eq!(rows.rows.len(), 2);
        assert_eq!(rows.rows[0].key, retired.key);
        assert_eq!(rows.rows[1].key, again.key);
        assert_eq!((rows.wall.phase, rows.wall.identifier), (6, 0x4ea));
        rows.sync(&mut mover, [again, retired].into_iter(), 4)
            .unwrap();
        assert_eq!(rows.rows.len(), 1);
        assert_eq!(rows.rows[0].key, again.key);
        assert_eq!(
            (rows.wall.phase, rows.wall.identifier, rows.wall.start_frame),
            (1, 0, 4)
        );
        // Event7 removes the entry now; unlike the ordinary end above it
        // cannot call the wall's slot5 or clear the shared record/flag.
        rows.wall.phase = 6;
        let record = rows.wall;
        rows.sync(&mut mover, std::iter::empty(), 4).unwrap();
        assert!(rows.rows.is_empty());
        rows.publish(&mut mover.pose);
        assert_eq!(mover.pose.flags & 0x80, 0x80);
        assert_eq!(mover.pose.wall_climb, Some(record));
        // B4C9D0's end test is independent of its active/start test. A
        // retired registration delivered after a gap must run slot5 even
        // when it never began and its start is still in the future.
        let never_began = Request {
            key: MoveKey {
                activation: 2,
                ..again.key
            },
            start_frame: Some(100),
            end_frame: Some(4),
            ..again
        };
        rows.sync(&mut mover, [never_began].into_iter(), 4).unwrap();
        assert!(rows.rows.is_empty());
        rows.publish(&mut mover.pose);
        assert_eq!(mover.pose.flags & 0x80, 0);
        assert_eq!(mover.pose.wall_climb, None);
    }

    #[test]
    fn explicit_zero_start_frame_is_not_an_unspecified_frame() {
        let world = Arc::new(ContactWorld::new(vec![]).unwrap());
        let mut mover = Mover::new(MoverSettings::default(), world, [0.0; 3], 0, 0x18).unwrap();
        let params = Behaviour::WallClimb(wall_climb::WallClimb::default());
        let request = Request {
            key: MoveKey {
                instance: 1,
                raw_state: 3,
                node_rid: 9,
                activation: 0,
            },
            priority: 2.0,
            start_frame: Some(0),
            end_frame: None,
            params: &params,
        };
        let mut rows = Rows::default();
        // Native's missing-stop sentinel is MAX, so frameMAX is not active
        // even with an explicit start0. At wrap, start0 remains exactly0.
        rows.sync(&mut mover, [request].into_iter(), u32::MAX)
            .unwrap();
        assert!(rows.rows.is_empty());
        rows.sync(&mut mover, [request].into_iter(), 0).unwrap();
        assert_eq!(rows.rows[0].start_frame, 0);
    }

    #[test]
    fn scheduled_state_end_uses_the_native_exclusive_bound_and_unsigned_wrap() {
        for frame in [5970, u32::MAX - 1] {
            let world = Arc::new(ContactWorld::new(vec![]).unwrap());
            let mut mover = Mover::new(MoverSettings::default(), world, [0.0; 3], 0, 0x18).unwrap();
            let params = Behaviour::WallClimb(wall_climb::WallClimb::default());
            let request = Request {
                key: MoveKey {
                    instance: 1,
                    raw_state: 3,
                    node_rid: 9,
                    activation: u32::from(u16::MAX),
                },
                priority: 2.0,
                start_frame: Some(frame.wrapping_sub(10)),
                end_frame: None,
                params: &params,
            };
            let mut rows = Rows::default();
            rows.sync(&mut mover, [request].into_iter(), frame).unwrap();
            rows.wall.phase = 6;
            rows.wall.identifier = 0x4ea;
            let record = rows.wall;
            let retired = Request {
                end_frame: Some(frame.wrapping_add(1)),
                ..request
            };
            rows.sync(&mut mover, [retired].into_iter(), frame).unwrap();
            assert_eq!(rows.rows.len(), 1);
            let row = &rows.rows[0];
            assert_eq!(row.key, request.key);
            assert_eq!(row.priority, request.priority);
            assert_eq!(row.start_frame, request.start_frame.unwrap());
            assert_eq!(row.end_frame, retired.end_frame);
            assert!(matches!(&row.run, Run::Wall(_)));
            rows.publish(&mut mover.pose);
            assert_eq!(mover.pose.flags & 0x80, 0x80);
            assert_eq!(mover.pose.wall_climb, Some(record));
            // B45560 copies ownerF+1 unchanged. B4C9D0 uses current<end
            // for participation and current>=end for slot5:5971 clears.
            rows.sync(&mut mover, [retired].into_iter(), frame + 1)
                .unwrap();
            assert!(rows.rows.is_empty());
            rows.publish(&mut mover.pose);
            assert_eq!(mover.pose.flags & 0x80, 0);
            assert_eq!(mover.pose.wall_climb, None);
            // Re-delivery of an expired registration cannot participate.
            rows.sync(&mut mover, [retired].into_iter(), frame + 1)
                .unwrap();
            assert!(rows.rows.is_empty());
        }
        let world = Arc::new(ContactWorld::new(vec![]).unwrap());
        let mut mover = Mover::new(MoverSettings::default(), world, [0.0; 3], 0, 0x18).unwrap();
        let params = Behaviour::WallClimb(wall_climb::WallClimb::default());
        let request = Request {
            key: MoveKey {
                instance: 1,
                raw_state: 3,
                node_rid: 9,
                activation: 0,
            },
            priority: 2.0,
            start_frame: Some(u32::MAX - 10),
            end_frame: None,
            params: &params,
        };
        let mut rows = Rows::default();
        rows.sync(&mut mover, [request].into_iter(), u32::MAX - 1)
            .unwrap();
        rows.wall.phase = 6;
        // C40B30's wrapping MAX+1 produces stop0. The literal unsigned
        // native current>=stop comparison ends it immediately atMAX.
        let wrapped = Request {
            end_frame: Some(0),
            ..request
        };
        rows.sync(&mut mover, [wrapped].into_iter(), u32::MAX)
            .unwrap();
        assert!(rows.rows.is_empty());
        rows.publish(&mut mover.pose);
        assert_eq!(mover.pose.flags & 0x80, 0);
        assert_eq!(mover.pose.wall_climb, None);
        rows.sync(&mut mover, [wrapped].into_iter(), 0).unwrap();
        assert!(rows.rows.is_empty());
    }
}
