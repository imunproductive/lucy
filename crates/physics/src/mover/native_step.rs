//! Common ordered mover hooks, following B4B1D0's forward row loops.
use super::native::{Request, Rows, Run};
use super::*;

impl Mover {
    /// All native requests remain installed. A hook's handled bit is ORed
    /// across rows; individual handlers decide whether to honor it. The
    /// command's view is held within the view limits first, as the
    /// client's command path does before the mover ticks
    /// ([`hold_view`]).
    pub fn step_pose_requests<'a>(
        &mut self,
        rays: &TriangleIndex,
        mut command: Command,
        dt: f64,
        requests: impl Iterator<Item = Request<'a>> + Clone,
    ) -> Result<(), HullContactError> {
        let base = self
            .profiles
            .at(command.frame)
            .unwrap_or(&self.authored_base);
        if self.base != *base {
            self.base = *base;
            self.probe = GroundProbe::new(base).expect("authored mover profile's ground probe");
        }
        hold_view(&self.view_limits.at(command.frame), &mut command);
        let mut rows = std::mem::take(&mut self.native);
        let result = rows
            .sync(self, requests, command.frame)
            .and_then(|()| self.step_native_rows(rays, command, dt, &mut rows));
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
    ) -> Result<(), HullContactError> {
        let mut overridden_facing = false;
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
        self.both_teams = active.intent(BOTH_TEAMS, 0.0) > CAP_TINY;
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
        // Scalar intents 20/21 replace the jump and crouch buttons.
        let pressed = |intent, button| {
            active.intent(intent, f64::from(u8::from(command.buttons & button != 0))) > 0.5
        };
        let frame = |mover: &Mover| wall_climb::Frame {
            feet: mover.pose.position.map(|v| v as f32),
            velocity: mover.pose.velocity.map(|v| v as f32),
            input,
            raw_throttles: [command.right, command.forward],
            category: mover.category,
            airborne: mover.posture.flags & IN_AIR != 0,
            radius,
            midpoint,
            settings,
            base_forward,
            frame: command.frame,
            dt: dt as f32,
        };
        let mut spring_anchor = self
            .posture
            .spring_anchor(self.pose.position[1], &self.base);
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
                Run::Flight(_) => {
                    self.leave_platform(dt as f32);
                    if self.posture.flags & IN_AIR == 0 {
                        self.posture.take_off();
                    }
                    self.posture.hold(
                        command.frame,
                        &self.base,
                        input.aim_held,
                        |radius, top| self.body.try_resize(radius, top),
                    )?;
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
                                driven: false,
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
            let probe = self.probe.probe_in(
                rays,
                self.body.query_world(),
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
            // Ordinary posture anchors after platform placement/reparenting,
            // before its stance change and ground snap.
            spring_anchor = self
                .posture
                .spring_anchor(self.pose.position[1], &self.base);
            self.posture.advance(
                PostureStep {
                    command: &command,
                    base: &self.base,
                    values: &settings,
                    mods: &active,
                    probe,
                    dt,
                    aim_held: input.aim_held,
                    driven: false,
                },
                &mut self.pose.position,
                &mut self.pose.velocity,
                |radius, top| self.body.try_resize(radius, top),
            )?;
            normal = probe.ground.map_or(normal, |hit| hit.normal);
        }
        // Slot10 follows every slot8 handler, whoever claimed posture. Only
        // a driving kind1 (B58410) and kind13 (B583A0) suppress the common
        // recurrence; wall/ledge/path/turn/flight return false (A14CC10).
        let spring_handled = rows.rows.iter().any(|row| match &row.run {
            Run::MoveTo(run) => rows.move_to_present && run.drives(&rows.move_to),
            Run::Rise(_) => true,
            _ => false,
        });
        if !spring_handled {
            self.posture.settle_spring(
                spring_anchor,
                self.pose.position[1],
                &self.base,
                &settings,
                dt as f32,
            );
        }
        let driven = rows.driving();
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
                Run::Hover(hover) => {
                    let previous = velocity.map(|axis| axis as f32);
                    let advanced = hover.advance(previous, dt as f32);
                    velocity = advanced.map(f64::from);
                    // Kind 6's slot 11 returns false: take off before
                    // ordinary friction/gravity, after the spring update.
                    if advanced[1] - previous[1] > TAKE_OFF as f32 {
                        self.posture.take_off();
                    }
                }
                Run::Flight(flight) => {
                    if let Some(value) = flight.velocity(
                        handled,
                        velocity.map(|v| v as f32),
                        flight::Frame {
                            input,
                            jump: pressed(modifiers::JUMP_INTENT, lucy_wire::commands::JUMP),
                            crouch: pressed(modifiers::CROUCH_INTENT, lucy_wire::commands::CROUCH),
                            settings: &settings,
                            base_forward,
                            dt: dt as f32,
                        },
                    ) {
                        velocity = value.map(f64::from);
                        self.posture.take_off();
                        handled = true;
                    }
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
                    match run.step(&mut rows.nav_path, self.pose.position, input.forward(), dt) {
                        path_walk::Velocity::Set(value) => {
                            velocity = value;
                            handled = true;
                        }
                        path_walk::Velocity::Keep => handled = true,
                        path_walk::Velocity::Default => {}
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
                    if phase != 6 && rows.wall.phase == 6 || phase == 6 && rows.wall.phase == 1 {
                        self.posture.take_off();
                    }
                }
                _ => {}
            }
        }
        let ground = self.posture.ground();
        if !handled {
            velocity = VelocityStep {
                base: &self.base,
                settings: &settings,
                input,
                ground,
                crouched: self.posture.crouched(),
                dt,
            }
            .advance(velocity);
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
        let move_scale = active.intent(MOVE_TIME_SCALE, 1.0).clamp(0.0, 100.0) as f32;
        // B4D9C0 slot16 stops at the first true return. Claiming the
        // hook and actually writing a destination are separate flags.
        for row in &rows.rows {
            match row.run {
                Run::Rise(rise) => {
                    vertical = self.rise_to(rise, velocity, command.frame, dt)?;
                    moved = true;
                    break;
                }
                Run::Blink(config)
                    if command.frame >= row.start_frame
                        && command.frame < row.end_frame.unwrap_or(u32::MAX)
                        && move_scale > 0.004_f32 =>
                {
                    // 4BFC70 initializes the supported ordinary mover's
                    // +1588 subtype to0. B54590 separately excludes2;
                    // it is not a ground/air or death-state alias.
                    let point = if let Some(target) = config.target {
                        target
                    } else {
                        let [fx, _, fz] = wall_climb::forward(input.yaw);
                        let right = command.right as f32 * (1.0 / 127.0);
                        let forward = command.forward as f32 * (1.0 / 127.0);
                        blink::solve(
                            &self.body,
                            self.navigation.as_ref().and_then(|nav| nav.ai_cells()),
                            config,
                            blink::Frame {
                                feet: self.pose.position.map(|axis| axis as f32),
                                flags: self.posture.flags,
                                query_category: self.category,
                                forward: [fx, 0.0, fz],
                                throttle: [
                                    forward * fx - right * fz,
                                    0.0,
                                    forward * fz + right * fx,
                                ],
                                stand_height: self.base.stand_height as f32,
                                circle_radius: self.base.ground_circle_radius as f32,
                                circle_rays: self.base.ground_circle_rays,
                                slope_degrees: self.base.max_slope as f32,
                            },
                        )?
                    };
                    if config.target.is_some()
                        || crate::contact::math::dot(point, point) >= 1.175_494_4e-36
                    {
                        let lift = self.lift();
                        self.pose.position = point.map(f64::from).map(snap);
                        self.body.teleport([point[0], point[1] + lift, point[2]]);
                        velocity[1] = 0.0;
                        vertical = 0.0;
                        if let Some(heading) = config.heading {
                            self.pose.yaw = i32::from(kinematics::units(heading) as i16);
                            self.pose.pitch = 0;
                            overridden_facing = true;
                        }
                    } else {
                        // B53AF0 failed: B54590 still returns true.
                        // B4D9C0 runs a zero-delta capsule request, not
                        // the lower row or ordinary velocity movement.
                        let seconds = (dt as f32) * move_scale;
                        let (position, touching) = {
                            let result = self.body.move_capsule([0.0; 3], seconds)?;
                            (result.position, result.touching)
                        };
                        self.place(rays, position, touching);
                    }
                    self.pose.velocity = velocity.map(snap);
                    moved = true;
                    break;
                }
                _ => {}
            }
        }
        if !moved {
            // Scalar27 scales common displacement only (B4DFF6),
            // including MoveTo, not ordinary velocity or Rise's slot16.
            let move_dt = (dt as f32) * move_scale;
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
                vertical =
                    self.move_body(rays, velocity, normal, grounded, f64::from(move_dt), carry)?;
            }
        }
        self.posture
            .finish_fall(settings.gravity_scale, vertical, posture::project_fall);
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
        if !overridden_facing {
            self.pose.yaw = input.yaw;
            self.pose.pitch = i32::from(input.pitch);
        }
        self.pose.flags = self.posture.flags;
        rows.publish(&mut self.pose);
        self.pose.air_ticks = self.posture.air_ticks;
        self.pose.crouch_frame = self.posture.crouch_end;
        self.pose.gravity = settings.gravity_scale;
        self.pose.spring = self.posture.spring_steps().map(i32::from);
        self.pose.spring_speed = f64::from(self.posture.spring_speed());
        self.pose.fall = self.posture.fall;
        self.step_motion(dt);
        self.record_history(dt);
        Ok(())
    }
}
