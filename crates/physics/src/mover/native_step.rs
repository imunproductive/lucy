//! Common ordered mover hooks, following B4B1D0's forward row loops.
use super::native::{Request, Rows, Run};
use super::*;

fn native_velocity(step: &VelocityStep<'_>, previous: [f64; 3]) -> [f64; 3] {
    step.advance(previous)
}

impl Mover {
    /// All native requests remain installed. A hook's handled bit is ORed
    /// across rows; individual handlers decide whether to honor it.
    pub fn step_pose_requests<'a>(
        &mut self,
        rays: &TriangleIndex,
        command: Command,
        dt: f64,
        requests: impl Iterator<Item = Request<'a>> + Clone,
    ) -> Result<(), HullContactError> {
        self.step_pose_requests_with(
            rays,
            command,
            dt,
            requests,
            native_velocity,
            posture::project_fall,
        )
    }

    pub(super) fn step_pose_requests_with<'a>(
        &mut self,
        rays: &TriangleIndex,
        command: Command,
        dt: f64,
        requests: impl Iterator<Item = Request<'a>> + Clone,
        velocity_step: impl FnOnce(&VelocityStep<'_>, [f64; 3]) -> [f64; 3],
        project_fall: impl FnOnce(f32, &posture::FallProjection) -> f32,
    ) -> Result<(), HullContactError> {
        let mut rows = std::mem::take(&mut self.native);
        let result = rows
            .sync(self, requests, command.frame)
            .and_then(|()| {
                self.step_native_rows(
                    rays, command, dt, &mut rows, velocity_step, project_fall,
                )
            });
        self.native = rows;
        result
    }

    pub fn move_ends(&self) -> &[(MoveKey, MoveEnd)] {
        &self.native.ends
    }

    fn step_native_rows(
        &mut self,
        rays: &TriangleIndex,
        command: Command,
        dt: f64,
        rows: &mut Rows,
        velocity_step: impl FnOnce(&VelocityStep<'_>, [f64; 3]) -> [f64; 3],
        project_fall: impl FnOnce(f32, &posture::FallProjection) -> f32,
    ) -> Result<(), HullContactError> {
        let rewinding = self.rewinding();
        let once = std::mem::take(&mut self.once);
        let mut changes = std::mem::take(&mut self.velocity_changes);
        changes.sort_by(|(left, _), (right, _)| left.total_cmp(right));
        let active = self.modifiers.at(command.frame).with_once(&once);
        let active_vectors = self.vector_modifiers.at(command.frame);
        let settings = active.settings(&self.base);
        self.body
            .set_character_collision(f64::from(settings.character_collision) > 0.000_011_920_929);
        self.speed_scale = active.speed_scale();
        self.knockback_scale = active.intent(KNOCKBACK_SCALE, 1.0).max(0.0);
        let mut input = MotionInput::new(&command, &active, &active_vectors);
        // Slot7: Turn does not consult the prior handled flag.
        let mut turn_yaw = self.pose.yaw;
        for row in &mut rows.rows {
            if let Run::Turn(run) = &mut row.run
                && rows.turn_present
            {
                turn_yaw = run.step(&mut rows.turn_rate, turn_yaw, command.right, dt as f32);
                input.yaw = turn_yaw;
                input.pitch = self.pose.pitch as i16;
                input.aim_held = false;
            }
        }
        let radius = self.body.pose().radius;
        let height = if self.posture.crouched() {
            self.base.crouch_height
        } else {
            self.base.stand_height
        } as f32;
        let midpoint = if self.posture.crouched() {
            self.base.crouch_pogo
        } else {
            self.base.stand_pogo
        } as f32;
        let base_forward = self.base.run_forward as f32;
        let frame = |mover: &Mover| wall_climb::Frame {
            feet: mover.pose.position.map(|v| v as f32),
            velocity: mover.pose.velocity.map(|v| v as f32),
            input,
            raw_throttles: [command.right, command.forward],
            airborne: mover.posture.flags & IN_AIR != 0,
            radius,
            midpoint,
            settings,
            base_forward,
            frame: command.frame,
            dt: dt as f32,
        };
        let mut posture_handled = false;
        // Slot8: MoveTo/Rise always run; wall explicitly honors handled.
        for row in &mut rows.rows {
            match &mut row.run {
                Run::MoveTo(run) if rows.move_to_present && run.drives(&rows.move_to) => {
                    self.leave_platform(dt as f32);
                    self.posture.hold(
                        command.frame,
                        &self.base,
                        input.aim_held,
                        |radius, top| self.body.try_resize(radius, top),
                    )?;
                    posture_handled = true;
                }
                Run::Rise(_) => {
                    self.leave_platform(dt as f32);
                    self.posture.rise_hold();
                    posture_handled = true;
                }
                Run::Wall(run) => {
                    row.posture_claimed = posture_handled;
                    if posture_handled || !rows.wall_present {
                        continue;
                    }
                    let was_active = run.active(&rows.wall);
                    let held = run.acquire(&mut rows.wall, self.body.world(), frame(self))?;
                    if was_active && !run.active(&rows.wall) {
                        self.posture.take_off();
                    }
                    if held {
                        self.posture.advance(
                            PostureStep {
                                command: &command,
                                base: &self.base,
                                values: &settings,
                                mods: &active,
                                probe: ground::ProbeResult {
                                    ground: None,
                                    non_ground_under: false,
                                    shape: None,
                                },
                                dt,
                                aim_held: input.aim_held,
                                driven: rewinding,
                            },
                            &mut self.pose.position,
                            &mut self.pose.velocity,
                            |radius, top| self.body.try_resize(radius, top),
                        )?;
                        posture_handled = true;
                    }
                }
                _ => {}
            }
        }
        let mut carry = [0.0; 3];
        let mut normal = [0.0, 1.0, 0.0];
        if !posture_handled {
            let start = self.ride_in_world(dt as f32);
            let [sx, sy, sz] = start.shift.map(f64::from);
            let [x, y, z] = self.pose.position;
            let probe = self.probe.probe(
                rays,
                self.body.world(),
                &settings,
                ProbePose {
                    feet: [x + sx, y + sy, z + sz],
                    velocity: self.pose.velocity,
                    spring: self.posture.spring_offset(),
                    crouched: self.posture.crouched(),
                    airborne: self.posture.ground() != Ground::Standing,
                },
                dt,
                self.category,
            )?;
            carry = self.reparent(probe.ground.and(probe.shape), start, dt as f32);
            self.posture.advance(
                PostureStep {
                    command: &command,
                    base: &self.base,
                    values: &settings,
                    mods: &active,
                    probe,
                    dt,
                    aim_held: input.aim_held,
                    driven: rewinding,
                },
                &mut self.pose.position,
                &mut self.pose.velocity,
                |radius, top| self.body.try_resize(radius, top),
            )?;
            normal = probe.ground.map_or(normal, |hit| hit.normal);
        }
        if self.motion.is_some() {
            self.leave_platform(dt as f32);
        }
        let driven = rows.driving();
        if !self.step_motion(rays, normal, dt)? {
            let mut velocity = self.pose.velocity;
            let mut handled = false;
            // Slot11: do not break when claimed. B52F30 and B53130 ignore
            // handled and can overwrite earlier velocity. B53320 cannot.
            for row in &mut rows.rows {
                match &mut row.run {
                    Run::MoveTo(run) if rows.move_to_present && run.drives(&rows.move_to) => {
                        velocity = run.step(
                            &mut rows.move_to,
                            self.pose.position,
                            velocity,
                            &mut self.posture.air_ticks,
                            dt,
                        );
                        handled = true;
                    }
                    Run::Path(run) if rows.nav_present => {
                        match run.step(
                            &mut rows.nav_path,
                            self.navigation.as_deref().and_then(Navigation::ai_cells),
                            self.pose.position,
                            input.forward(),
                            dt,
                        ) {
                            path_walk::Velocity::Set(value) => {
                                velocity = value;
                                handled = true;
                            }
                            path_walk::Velocity::Keep => handled = true,
                            path_walk::Velocity::Default => {}
                        }
                    }
                    Run::Ledge(run) if rows.nav_present => {
                        let begins = run.acquire(
                            &mut rows.nav_path,
                            ledge::Probe {
                                world: self.body.world(),
                                cells: self.navigation.as_deref().and_then(Navigation::ai_cells),
                                feet: self.pose.position.map(|v| v as f32),
                                yaw: input.yaw,
                                forward_throttle: input.forward() as f32,
                                radius,
                                height,
                                slope_cosine: f64::from(
                                    self.base.max_slope as f32 * wall_climb::RADIANS,
                                )
                                .cos() as f32,
                            },
                        )?;
                        if begins {
                            self.posture.take_off();
                            self.posture.air_ticks = 0;
                            self.leave_platform(dt as f32);
                        }
                        match run.step(&mut rows.nav_path, self.pose.position, input.forward(), dt)
                        {
                            path_walk::Velocity::Set(value) => {
                                velocity = value;
                                handled = true;
                            }
                            path_walk::Velocity::Keep => handled = true,
                            path_walk::Velocity::Default => {}
                        }
                    }
                    Run::Hover(hover) => {
                        let previous = velocity.map(|axis| axis as f32);
                        let advanced = hover.advance(previous, dt as f32);
                        velocity = advanced.map(f64::from);
                        // Kind 6 does not claim slot11: ordinary velocity
                        // still runs after its acceleration/damping.
                        if advanced[1] - previous[1] > TAKE_OFF as f32 {
                            self.posture.take_off();
                        }
                    }
                    Run::Wall(run) if rows.wall_present && !handled && !row.posture_claimed => {
                        let phase = rows.wall.phase;
                        if matches!(phase, 3 | 4) && run.active(&rows.wall) {
                            self.posture.wall_land();
                        }
                        let mut body = frame(self);
                        body.velocity = velocity.map(|v| v as f32);
                        if let Some(value) = run.velocity(&mut rows.wall, body) {
                            velocity = value.map(f64::from);
                            handled = true;
                        }
                        // B5FF70 takes off on exhaustion; B60DB0 also
                        // calls B5FDB0 -> AD0370 when a grounded phase6
                        // rearms. That release is not an ordinary landing.
                        if phase != 6 && rows.wall.phase == 6 || phase == 6 && rows.wall.phase == 1
                        {
                            self.posture.take_off();
                        }
                    }
                    _ => {}
                }
            }
            let ground = self.posture.ground();
            if !handled {
                velocity = velocity_step(
                    &VelocityStep {
                        base: &self.base,
                        settings: &settings,
                        input,
                        ground,
                        crouched: self.posture.crouched(),
                        dt,
                    },
                    velocity,
                );
            }
            let before = velocity;
            // Kind1's slot13 suppresses the common velocity modifiers while
            // its shared phase still drives, regardless of who wrote slot11.
            if !rows.driving() {
                let parent_velocity = self
                    .riding
                    .map_or([0.0; 3], |riding| riding.carry.map(f64::from));
                velocity = active_vectors.velocity(
                    active.limit_velocity(velocity, settings.jump_speed),
                    parent_velocity,
                    &changes,
                );
            }
            if !handled && ground != Ground::Standing {
                self.posture.apply_fall(settings.gravity_scale, dt);
            }
            // Native own impulses are added after ordinary velocity/mods
            // and fall, before takeoff and the slot16 displacement hooks.
            // Run11's first pushed record is [0,5,-20], air ticks0:
            // applying it at pose entry incorrectly drags/gravitates it.
            velocity = self.take_push(command.frame, velocity);
            if narrow(velocity[1] - before[1]) > TAKE_OFF {
                self.posture.take_off();
            }
            let grounded = self.posture.ground() == Ground::Standing && !rows.wall_active();
            let mut moved = false;
            let mut vertical = velocity[1];
            // Slot16: every Rise row is invoked in order, not a global winner.
            for row in &rows.rows {
                if let Run::Rise(rise) = row.run {
                    vertical = self.rise_to(rise, velocity, command.frame, dt)?;
                    moved = true;
                }
            }
            if !moved {
                // Scalar27 scales common displacement only (B4DFF6),
                // including MoveTo, not ordinary velocity or Rise's slot16.
                let move_dt =
                    (dt as f32) * (active.intent(MOVE_TIME_SCALE, 1.0).clamp(0.0, 100.0) as f32);
                if driven {
                    let [x, y, z] = velocity.map(|axis| axis as f32);
                    let movement = self
                        .body
                        .move_capsule([x * move_dt, y * move_dt, z * move_dt], move_dt)?;
                    let velocity = clip_velocity([x, y, z], movement.planes).map(f64::from);
                    let (position, touching) = (movement.position, movement.touching);
                    self.place(rays, position, touching);
                    self.pose.velocity = velocity.map(snap);
                    vertical = velocity[1];
                } else {
                    vertical = self.move_body(
                        rays,
                        velocity,
                        normal,
                        grounded,
                        f64::from(move_dt),
                        carry,
                    )?;
                }
            }
            self.posture
                .finish_fall(settings.gravity_scale, vertical, project_fall);
            // Slot18 completion is independent of the slot11 winner.
            for row in &mut rows.rows {
                let end = match &mut row.run {
                    Run::MoveTo(run) => {
                        if rows.move_to_present && run.flag() != 0 {
                            run.after_move(&mut rows.move_to, self.pose.position);
                        }
                        run.take_end(&rows.move_to)
                    }
                    Run::Path(run) => run.take_end(&rows.nav_path),
                    _ => None,
                };
                if let Some(end) = end {
                    rows.ends.push((row.key, end));
                }
            }
        }
        if !self.rewinding() {
            self.record_history();
        }
        if input.throttles != [0; 2] {
            self.last_input = Some(command.frame);
            self.pose.input_throttles = input.throttles;
        }
        self.pose.frame = Some(command.frame);
        self.pose.input_frame = match self.last_input {
            Some(frame) if frame == command.frame => None,
            frame => Some(frame.unwrap_or(NO_INPUT)),
        };
        self.pose.throttles = input.throttles;
        self.pose.yaw = input.yaw;
        self.pose.pitch = i32::from(input.pitch);
        self.pose.flags = self.posture.flags;
        rows.publish(&mut self.pose);
        self.pose.air_ticks = self.posture.air_ticks;
        self.pose.crouch_frame = self.posture.crouch_end;
        self.pose.gravity = settings.gravity_scale;
        self.pose.spring = self.posture.spring_steps().map(i32::from);
        self.pose.spring_speed = f64::from(self.posture.spring_speed());
        self.pose.fall = self.posture.fall;
        Ok(())
    }
}
