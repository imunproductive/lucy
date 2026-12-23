//! Begin handlers for state kinds with native behavior: movement sampling, target tags, health pools, stacks, cosmetics and chase variables.
//!
//! Client research (1.74): Anim (OnBegin 0x7FF78981DD90): with
//! m_playOverDuration (m_86701C3E) set, a timer at start + d follows
//! m_A3B86BB0 (animation finished), and unless m_2DEAE6A9 the state
//! finishes at start + d (timer 0x7FF789BD1E70, `vm/timers.rs`); without
//! it the duration is the animation asset's. Effect: its payload is its activation counter & 3
//! (reader 0x7FF789894540). ClientOnlyPulser (vtable 0x7FF78B549DE8): OnEnter
//! and every begin while active (0x7FF78990D6D0) pulse once, and the client
//! follows m_B6A27F9A once per pulse (0x7FF78990D872). Its payload (reader
//! 0x7FF78990D760) is a bit and the 8-bit pulse count: a count that moved on
//! pulses the client as often (mod 256); a state read for the first time
//! pulses once only with the bit set (or the node's m_C85E2CBA, node +0xF0),
//! else it takes the count as seen; it compares no time. So the VM stamps
//! each pulse with its time, and the frame writer sets the bit for a pulse
//! the client a frame goes to hasn't had (`pulse_on_wire` in `snapshot.rs`),
//! also one in an instance's first frame: the match end's card graphs
//! (`027F`, `0281`, `0282`, `0283`, `0B46`, `17CA`, `17E2`, `17E4`, `184C`,
//! `184D`, played on the mode entity by `180A` st16) begin their pulser from
//! their start entry with m_C85E2CBA unset, and only that first pulse runs
//! their client-only part (`027F`'s VICTORY/DEFEAT text: ModeGraphGaps.md
//! "ResultText").

use super::*;

/// A `MoveTo`'s exit limit the node leaves unset (`m_C1E1F78C`,
/// `m_03B764BE`, `m_6AC330A6`): the client's block filler
/// `0x7FF789C43A60` hands 10000 (`dword_7FF78B5266EC`), so the velocity is
/// not held.
const UNSET_EXIT_LIMIT: f64 = 10_000.0;

/// The local block kept by kind1. The mover record lives separately and
/// survives a changing target or a state-requested block refresh.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MoveTarget {
    block: MoveTo,
    entity: u32,
    bone: Option<u32>,
    pub(super) refresh: bool,
    forward_only: bool,
}

impl<'graph, 'world, 'machine, W: World + ?Sized> Vm<'graph, 'world, 'machine, W> {
    /// C407D0: native priority defaults to zero, and its participating
    /// start frame is the owner frame counter+1, not the timer's now_ms.
    pub(super) fn register_movement(
        &mut self,
        key: StateKey,
        node: &Node,
        params: Behaviour,
    ) -> bool {
        let metadata = self
            .machine
            .movements
            .get(&key)
            .map(|movement| (movement.priority, movement.start_frame));
        let (priority, start_frame) = match metadata {
            Some(metadata) => metadata,
            None => {
                let Some(priority) = self.movement_number(
                    key.instance,
                    node,
                    field(&node.fields, "m_priority"),
                    0.0,
                ) else {
                    return false;
                };
                (priority as f32, self.machine.frame.wrapping_add(1))
            }
        };
        let activation = self
            .state(key)
            .expect("registering movement state")
            .activation;
        self.machine.movements.insert(
            key,
            MoveRequest {
                instance: key.instance,
                raw_state: key.raw,
                node_rid: node.rid,
                activation,
                params,
                priority,
                start_frame,
                end_frame: None,
            },
        );
        true
    }

    /// Native C5DC30 (begin C53AF0, update C53F00, slot15 C53F10) writes
    /// the evaluated float to the evaluated target's mover `+0xD30`.
    /// End C53B50 resolves the target again and writes zero, without
    /// reading either float config (`m_D94084AF` is not an end value).
    pub(super) fn apply_eye_offset(&mut self, key: StateKey, node: &Node, ending: bool) {
        let site = self.site(key.instance, node);
        let watcher = (!ending).then_some(key);
        let Some(Value::Entity(target)) =
            self.evaluate(key.instance, node, field(&node.fields, "m_target"), watcher)
        else {
            self.report(site, Issue::UnsupportedField("eye offset target"));
            return;
        };
        let offset = if ending {
            0.0
        } else {
            let Some(value) = self.evaluate(
                key.instance,
                node,
                field(&node.fields, "m_F35B6FEA"),
                watcher,
            ) else {
                return;
            };
            f64::from(expr::to_float(&value) as f32)
        };
        if !self.world.set_eye_offset(site, target, offset) {
            self.report(site, Issue::UnsupportedField("eye offset mover"));
        }
    }

    pub(super) fn has_no_ai_control_target(&mut self, id: u16, node: &Node) -> bool {
        let site = self.site(id, node);
        node.is_networked()
            && node.remote == -1
            && expr::native_shape(field(&node.fields, "m_00D49978"), "STU_B5A0CAF0", None)
            && self
                .world
                .related_entity(site, EntityRelation::AiControlEntity, site.entity)
                == Some(0)
    }

    /// The movement sampler (`STU_96F1DBCF`): its outputs follow the owner's
    /// 13 movement bits. On a tick (`edges`) it also follows its two plugs,
    /// which only Doomfist (graph `0D06`) and Baptiste (`1983`) link, as the
    /// client's update `0x7FF789C4D420` does: from airborne (bit 0) to
    /// grounded `m_2102C541` (Doomfist's sets his grounded variable `0221`),
    /// from grounded to airborne `m_E37BC6C2` (Baptiste's checks the jump
    /// button for the Exo Boots), and airborne in both samples with the air
    /// ticks back at 0 (landed and left again in one move) both, landing
    /// first.
    pub(super) fn update_movement_sample(
        &mut self,
        key: StateKey,
        node: &Node,
        previous: u16,
        edges: bool,
    ) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let Some(sample) = self
            .world
            .movement_sample(site)
            .filter(|&mask| mask < 1 << 13)
        else {
            self.report(site, Issue::UnsupportedField("owner movement sample"));
            return Ok(());
        };
        let changed = previous ^ sample;
        // C4D420 refreshes the identifier whenever either sample has bit12,
        // including a row change that leaves all boolean sample bits equal.
        if (previous | sample) & (1 << 12) != 0 {
            let identifier = self
                .world
                .owner_movement(site)
                .and_then(|pose| pose.wall_climb)
                .map_or(0, |record| record.identifier);
            self.put(
                key.instance,
                node,
                "m_A10CC74B",
                Value::Asset(if identifier == 0 {
                    0
                } else {
                    0x0d80_0000_0000_0000 | u64::from(identifier)
                }),
            )?;
        }
        let restarted = edges && previous & sample & 1 != 0 && self.world.movement_restarted(site);
        if changed == 0 && !restarted {
            return Ok(());
        }
        self.state_mut(key).expect("active movement sample").kind =
            StateKind::MovementSample(sample);
        for (bit, name) in MOVEMENT_BOOLEAN_OUTPUTS.iter().enumerate() {
            let mask = 1 << bit;
            if changed & mask == 0 {
                continue;
            }
            if let Some(variable) =
                expr::lvalue(field(&node.fields, name)).expect("validated movement sample output")
            {
                self.write(
                    source_key(key.instance, variable),
                    Value::Bool(sample & mask != 0),
                )?;
            }
        }
        if edges {
            let landed = previous & 1 != 0 && (sample & 1 == 0 || restarted);
            let took_off = sample & 1 != 0 && (previous & 1 == 0 || restarted);
            if landed {
                self.follow(key.instance, node, "m_2102C541", Some(key), 0)?;
            }
            if took_off {
                self.follow(key.instance, node, "m_E37BC6C2", Some(key), 0)?;
            }
        }
        Ok(())
    }

    pub(super) fn begin_target_tag(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let site = self.site(key.instance, node);
        let add = field(&node.fields, "m_targetTags");
        let suppress = field(&node.fields, "m_44D1BE94");
        let (literal, present) = match (add.is_null(), suppress.is_null()) {
            (false, true) => (add, true),
            (true, false) => (suppress, false),
            _ => {
                self.report(site, Issue::UnsupportedField("target tag operands"));
                return Ok(());
            }
        };
        // A literal, or an expression that gives one (`0FA8` st6:
        // `#1777 == TeamBlue ? 02B3 : 02B4`).
        let tag = match expr::target_tag_config(literal) {
            Some(tag) => Some(tag),
            None => match self.evaluate_quietly(key.instance, node, literal) {
                Some(Value::Asset(tag)) => Some(tag),
                _ => None,
            },
        };
        let Some(tag) = tag.filter(|&tag| tag != 0) else {
            self.report(site, Issue::UnsupportedField("target tag literal"));
            return Ok(());
        };
        let Some(Value::Entity(entity)) =
            self.evaluate(key.instance, node, field(&node.fields, "m_31714AFC"), None)
        else {
            self.report(site, Issue::UnsupportedField("target tag entity"));
            return Ok(());
        };
        let effect = TargetTagEffect {
            entity,
            tag,
            present,
        };
        if !self.world.set_target_tag_effect(site, effect, true) {
            self.report(site, Issue::UnsupportedField("target tag effect"));
            return Ok(());
        }
        self.state_mut(key).expect("active target tag").kind = StateKind::TargetTag {
            effect: Some(effect),
        };
        Ok(())
    }

    pub(super) fn begin_stack(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let Some(value) = self.evaluate(id, node, field(&node.fields, "m_value"), Some(key)) else {
            return Ok(());
        };
        let target = match expr::lvalue(field(&node.fields, "m_out_Var")) {
            Ok(Some(target)) => source_key(id, target),
            Ok(None) => return Ok(()),
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(());
            }
        };
        let priority = match expr::stack_priority(field(&node.fields, "m_priority")) {
            Ok(priority) => priority,
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(());
            }
        };
        self.state_mut(key).expect("active stack").linked_variable = Some(target);
        self.insert_link(
            target,
            VariableLink {
                state: key,
                priority,
                output: LinkValue::Fixed(value),
                stack: true,
            },
            depth,
        )
    }

    pub(super) fn begin_cosmetic(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let target = match expr::lvalue(field(&node.fields, "m_1DEF59FA")) {
            Ok(Some(target)) => source_key(key.instance, target),
            Ok(None) => return Ok(()),
            Err(error) => {
                self.report(self.site(key.instance, node), Issue::Expression(error));
                return Ok(());
            }
        };
        self.state_mut(key)
            .expect("active cosmetic")
            .linked_variable = Some(target);
        self.insert_link(
            target,
            VariableLink {
                state: key,
                priority: LINK_PRIORITY,
                stack: false,
                output: LinkValue::Fixed(Value::Handle {
                    kind: 1,
                    instance: u32::from(key.instance),
                    state: key.raw,
                    extra: 0,
                }),
            },
            depth,
        )
    }

    pub(super) fn begin_chase(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let output = field(&node.fields, "m_out_Var");
        let target = match expr::lvalue(output) {
            Ok(Some(target)) => Some(source_key(id, target)),
            Ok(None) if !output.is_null() => self.workshop_output(id, node, output),
            Ok(None) => None,
            Err(error) => {
                self.report(self.site(id, node), Issue::Expression(error));
                return Ok(());
            }
        };
        let initial = field(&node.fields, "m_EB0FC261");
        let current = if initial.is_null() {
            target.map_or(Value::Null, |target| self.machine.value(target, None))
        } else {
            let Some(value) = self.evaluate(id, node, initial, None) else {
                return Ok(());
            };
            value
        };
        let current = chase_value(&current);
        let Some(remaining_ms) = self.chase_duration(id, node) else {
            return Ok(());
        };
        let Some(timed) = self.timed_chase(id, node) else {
            return Ok(());
        };
        let now = self.machine.now_ms;
        let state = self.state_mut(key).expect("active chase");
        state.chase = Some(ChasePayload {
            current: current.clone(),
            reached: false,
            remaining_ms,
            last_ms: now,
            timed,
        });
        state.linked_variable = target;
        if let Some(target) = target {
            let old = self.machine.value(target, None);
            self.set_base(target, current);
            self.insert_link(
                target,
                VariableLink {
                    state: key,
                    priority: LINK_PRIORITY,
                    output: LinkValue::Chase,
                    stack: false,
                },
                depth,
            )?;
            self.notify_value(target, &old, None)?;
        }
        if !self.arm_chase_arrival(key)? {
            self.register_tick(key, now);
        }
        Ok(())
    }

    /// The chase's duration in ms (`m_5BEFF040`), if it has one; None: the
    /// config failed to evaluate (reported).
    fn chase_duration(&mut self, id: u16, node: &Node) -> Option<Option<i64>> {
        if !configured(node, "m_5BEFF040") {
            return Some(None);
        }
        let value = self.evaluate(id, node, field(&node.fields, "m_5BEFF040"), None)?;
        // The client's begin `0x7FF78AAAF430`: `mulss` by 1000 then
        // `cvttss2si`, so 1.4 s is 1400 ms (1399 in f64).
        Some(Some((expr::to_float(&value) as f32 * 1000.0) as i64))
    }

    /// `0x7FF78AAB0400`'s test for a [`TimedChase`]: no destination bone or
    /// object, the destination and the speed absent or a constant
    /// (`STUConfigVarInt` or `STUConfigVarFloat`, `0x7FF78A3D4380`,
    /// `0x7FF78A3D4350`), and the speed above 1.2e-5; else the chase steps
    /// each frame. None: a config that failed to evaluate (reported).
    fn timed_chase(&mut self, id: u16, node: &Node) -> Option<Option<TimedChase>> {
        let constant = |name| match field(&node.fields, name) {
            Json::Null | Json::Number(_) => true,
            config => matches!(
                config.get("$").and_then(Json::as_str),
                Some("STUConfigVarInt" | "STUConfigVarFloat")
            ),
        };
        let present = |name| !field(&node.fields, name).is_null();
        if present("m_destinationBone")
            || present("m_destinationObject")
            || !constant("m_destination")
            || !constant("m_9B0385B4")
        {
            return Some(None);
        }
        let rate = if present("m_9B0385B4") {
            let value = self.evaluate(id, node, field(&node.fields, "m_9B0385B4"), None)?;
            expr::to_float(&value) as f32
        } else {
            1.0
        };
        if f64::from(rate) <= expr::EPSILON {
            return Some(None);
        }
        let destination = self.evaluate(id, node, field(&node.fields, "m_destination"), None)?;
        Some(Some(TimedChase {
            destination: chase_value(&destination),
            rate: f64::from(rate),
        }))
    }

    /// A timed chase's one timer, from where it is now (`0x7FF78AAB0400`
    /// posts it at the begin and when a write restarts the chase); false for
    /// a chase that steps each frame.
    fn arm_chase_arrival(&mut self, key: StateKey) -> Result<bool, InitFault> {
        let Some(delay) = self
            .state(key)
            .and_then(|state| state.chase.as_ref())
            .and_then(ChasePayload::arrival_ms)
        else {
            return Ok(false);
        };
        self.machine.queues.retain(
            key.instance,
            |_, event| !matches!(event, Event::Timer(raw, CHASE_ARRIVAL) if *raw == key.raw),
        );
        self.post_after(key.instance, delay, Event::Timer(key.raw, CHASE_ARRIVAL))?;
        Ok(true)
    }

    /// A timed chase's timer: it is at its destination now (event 0 of
    /// `0x7FF78AAA7F50`, `0x7FF78AAB0960`), and finishes unless it keeps
    /// running (`m_CB671004`).
    pub(super) fn chase_arrived(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let now = self.machine.now_ms;
        let Some(state) = self.state_mut(key) else {
            return Ok(());
        };
        let target = state.linked_variable;
        let Some(chase) = state.chase.as_mut().filter(|chase| !chase.reached) else {
            return Ok(());
        };
        let Some(timed) = chase.timed.clone() else {
            return Ok(());
        };
        // What the variable's watchers last heard: a timed chase tells
        // them nothing on the way.
        let before = std::mem::replace(&mut chase.current, timed.destination);
        chase.reached = true;
        chase.last_ms = now;
        if chase.remaining_ms.is_some() {
            chase.remaining_ms = Some(0);
        }
        if let Some(target) = target {
            self.notify_value(target, &before, None)?;
        }
        self.post(key.instance, Event::ChaseReached(key.raw))?;
        if !configured(node, "m_CB671004") {
            self.post(key.instance, Event::Finish(key.raw))?;
        }
        Ok(())
    }

    /// A chase's frame (`0x7FF78AAB1050`): the destination evaluated again,
    /// then the step toward it. One that keeps running (`m_CB671004`) goes
    /// on after it arrives, as the client's update does (it has no arrival
    /// gate): it follows a destination that moves on and arrives again
    /// (`0x7FF78AAB0960` posts the arrival only when the value changes);
    /// Reinhardt's barrier pitch limit `0095` st21 follows the ground
    /// ahead of him so (#502). Others finish at the arrival.
    pub(super) fn tick_chase(&mut self, key: StateKey) -> Result<(), InitFault> {
        let id = key.instance;
        let now = self.machine.now_ms;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("chase state");
        let keep_running = configured(node, "m_CB671004");
        let Some(state) = self.state_mut(key) else {
            return Ok(());
        };
        let target = state.linked_variable;
        let Some(chase) = state.chase.as_mut() else {
            return Ok(());
        };
        let elapsed = (now - chase.last_ms) as i64;
        chase.last_ms = now;
        if elapsed == 0 || chase.reached && !keep_running {
            return Ok(());
        }
        let mut next = chase.clone();
        let before = target.map(|target| self.machine.value(target, None));
        let Some(destination) =
            self.evaluate(id, node, field(&node.fields, "m_destination"), Some(key))
        else {
            return Ok(());
        };
        let destination = chase_value(&destination);
        let (was_reached, was) = (next.reached, next.current.clone());
        if let Some(remaining) = next.remaining_ms {
            if remaining <= elapsed {
                next.current = destination;
                next.reached = true;
            } else {
                let share = f64::from((elapsed as f64 / remaining as f64) as f32);
                next.current = chase_lerp(next.current, destination, share);
                next.remaining_ms = Some(remaining - elapsed);
            }
        } else {
            let rate = field(&node.fields, "m_9B0385B4");
            let rate = if rate.is_null() {
                1.0
            } else {
                let Some(value) = self.evaluate(id, node, rate, Some(key)) else {
                    return Ok(());
                };
                expr::to_float(&value)
            };
            if rate > 0.0 {
                // The client's step (`0x7FF78AAAFAB0`, from the per-frame
                // update `0x7FF78AAB1050` and the read `0x7FF78AAAEC80`):
                // `f32(f32(dt) * 0.001) * rate`; it arrives when the
                // distance left is at most the step plus a float's epsilon,
                // and else moves by the step alone.
                let seconds = elapsed as f32 * 0.001;
                let step = f64::from(seconds * rate as f32);
                (next.current, next.reached) =
                    if chase_distance(&next.current, &destination) > step + expr::EPSILON {
                        (chase_step(next.current, destination, step).0, false)
                    } else {
                        (destination, true)
                    };
            }
        }
        let arrived = next.reached && !(was_reached && next.current == was);
        self.state_mut(key).expect("active chase").chase = Some(next);
        if let (Some(target), Some(before)) = (target, before) {
            self.notify_value(target, &before, None)?
        }
        if arrived {
            self.post(id, Event::ChaseReached(key.raw))?;
            if !keep_running {
                self.post(id, Event::Finish(key.raw))?
            }
        }
        Ok(())
    }

    pub(super) fn chase_write(&mut self, key: StateKey, target: VarKey) -> Result<(), InitFault> {
        let id = key.instance;
        let node = self
            .graph(id)
            .state(usize::from(key.raw))
            .expect("chase state");
        match field(&node.fields, "m_1E10B2B1").as_i64().unwrap_or(0) {
            0 => self.unlink_single_output(key, self.output_write_depth)?,
            1 => {
                let value = chase_value(&stored(&self.machine.snapshot, target));
                let now = self.machine.now_ms;
                let Some(chase) = self.state_mut(key).and_then(|state| state.chase.as_mut()) else {
                    return Ok(());
                };
                chase.current = value;
                if chase.timed.is_some() {
                    // The client starts it again from the written value
                    // (event 2: `0x7FF78AAAF430` with a2 = 1).
                    chase.last_ms = now;
                    chase.reached = false;
                    let Some(remaining_ms) = self.chase_duration(id, node) else {
                        return Ok(());
                    };
                    if let Some(chase) = self.state_mut(key).and_then(|state| state.chase.as_mut())
                    {
                        chase.remaining_ms = remaining_ms;
                    }
                    self.arm_chase_arrival(key)?;
                }
            }
            _ => (),
        }
        Ok(())
    }

    pub(super) fn finish_chase(&mut self, key: StateKey, depth: usize) -> Result<(), InitFault> {
        let now = self.machine.now_ms;
        let Some(state) = self.state_mut(key) else {
            return Ok(());
        };
        let Some(target) = state.linked_variable.take() else {
            return Ok(());
        };
        let current = state.chase.as_ref().map(|chase| chase.value_at(now));
        self.remove_link(key, target, current, depth)
    }

    /// `ClientOnlyPulser.pulse` in `ow174/game/script/nodes.py`: one more
    /// pulse (mod 256) at its begin and at every begin while active, stamped
    /// with its time (module notes).
    pub(super) fn pulse(&mut self, key: StateKey) {
        let now = self.machine.now_ms;
        let state = self.state_mut(key).expect("active pulser");
        if let StateKind::Pulser { pulses, .. } = state.kind {
            state.kind = StateKind::Pulser {
                pulses: pulses.wrapping_add(1),
                pulsed_ms: now,
            };
        }
    }

    /// Kind1's block (`C43A60`). `m_B060F688` gates client authority
    /// (`C41BC0`), not point/entity addressing; the server runs both values.
    /// A begin starts a new row (new priority and start frame).
    pub(super) fn begin_move_to(&mut self, key: StateKey, node: &Node) {
        self.machine.movements.remove(&key);
        self.machine.move_targets.remove(&key);
        self.move_to_block(key, node);
    }

    /// The block handed again by an active state with `m_84D349FB`
    /// (`C4CA20`): the row keeps its begin's priority and start frame.
    pub(super) fn move_to_block(&mut self, key: StateKey, node: &Node) {
        let id = key.instance;
        let site = self.site(id, node);
        let config = field(&node.fields, "m_destinationEntity");
        let entity = if config.is_null() {
            0
        } else {
            self.evaluate(id, node, config, None)
                .and_then(|value| expr::to_entity(&value))
                .filter(|&entity| expr::valid_entity(entity))
                .unwrap_or(0)
        };
        let config = field(&node.fields, "m_destinationBone");
        let bone = if config.is_null() {
            None
        } else {
            self.evaluate(id, node, config, None)
                .map(|value| match value {
                    Value::Asset(bone) => bone as u32,
                    value => expr::to_int(&value, 0) as u32,
                })
                .filter(|&bone| bone != 0)
        };
        for name in ["m_1866524C", "m_000B044B", "m_6D6BA94D"] {
            if self
                .evaluate(id, node, field(&node.fields, name), None)
                .is_some_and(|value| truthy(&value))
            {
                self.assume(
                    site,
                    &format!("STUStatescriptStateMoveTo {name}"),
                    "changes nothing",
                );
            }
        }
        let Some(Value::Vector(destination)) =
            self.evaluate(id, node, field(&node.fields, "m_865F3D01"), None)
        else {
            return;
        };
        let surface = match field(&node.fields, "m_7183E9CE") {
            Json::Null => Some([0.0; 3]),
            config => match self.evaluate(id, node, config, None) {
                Some(Value::Vector(surface)) => Some(surface),
                _ => None,
            },
        };
        // An unset number is the client's default for it (the block filler
        // `0x7FF789C43A60` hands its float reader `0x7FF789806350` 0, or
        // [`UNSET_EXIT_LIMIT`]).
        let numbers = [
            ("m_5BEFF040", 0.0),
            ("m_speed", 0.0),
            ("m_717EAFE7", 0.0),
            ("m_187E2318", 0.0),
            ("m_7F3716A6", 0.0),
            ("m_86EA271E", 0.0),
            ("m_725EB364", 0.0),
            ("m_C1E1F78C", UNSET_EXIT_LIMIT),
            ("m_03B764BE", UNSET_EXIT_LIMIT),
            ("m_6AC330A6", UNSET_EXIT_LIMIT),
        ]
        .map(|(name, unset)| self.move_number(id, node, name, unset));
        let (
            Some(surface),
            [
                Some(seconds),
                Some(speed),
                Some(acceleration),
                Some(slow_radius),
                Some(lateral_seconds),
                Some(stuck_distance),
                Some(stuck_seconds),
                Some(exit_horizontal),
                Some(exit_vertical),
                Some(exit_total),
            ],
        ) = (surface, numbers)
        else {
            return;
        };
        let flag = |vm: &mut Self, name: &str| {
            let config = field(&node.fields, name);
            !config.is_null()
                && vm
                    .evaluate(id, node, config, None)
                    .is_some_and(|value| truthy(&value))
        };
        let free_spot = flag(self, "m_EA99616F");
        let exit_on_end = flag(self, "m_AE1CEDB5");
        let refresh = flag(self, "m_84D349FB");
        let forward_only = flag(self, "m_B769BC47");
        if !destination
            .iter()
            .all(|axis| axis.is_finite() && axis.abs() <= MAX_MOVEMENT_AXIS)
        {
            return;
        }
        let target = MoveTarget {
            entity,
            bone,
            refresh,
            forward_only,
            block: MoveTo {
                destination,
                surface,
                free_spot,
                speed: if seconds > 1.192_092_9e-4 {
                    Speed::Seconds(seconds)
                } else {
                    Speed::MetresPerSecond(speed)
                },
                acceleration,
                slow_radius,
                lateral_seconds,
                stuck_distance,
                stuck_seconds,
                exit_horizontal,
                exit_vertical,
                exit_total,
                exit_on_end,
                abort_past: site.graph == grapple::GRAPPLING_HOOK,
                refresh,
            },
        };
        if refresh || entity != 0 {
            self.machine.move_targets.insert(key, target);
        } else {
            self.machine.move_targets.remove(&key);
        }
        self.update_move_target(key, node, target);
        if refresh || entity != 0 {
            self.register_tick(key, self.machine.now_ms);
        }
    }

    /// B59A50 transforms local destination every movement frame, even
    /// without m_84D349FB. A vanished valid entity retains the last target;
    /// an invalid destination handle addresses the world directly.
    pub(super) fn update_move_target(&mut self, key: StateKey, node: &Node, target: MoveTarget) {
        let mut block = target.block;
        if target.entity != 0 {
            let site = self.site(key.instance, node);
            // B71FD0's fallback belongs to kind1, not the shared frame API:
            // attachment kind8 must distinguish an absent requested frame.
            let transform = self
                .world
                .entity_transform(site, target.entity, target.bone, None)
                .or_else(|| self.world.entity_transform(site, target.entity, None, None));
            if let Some(transform) = transform {
                block.destination = transform.place(block.destination);
                let mut rotation = transform;
                rotation.translation = [0.0; 3];
                block.surface = rotation.place(block.surface);
                // Nonzero local offsets anticipate the target's next frame.
                // m_B769BC47 clips its backward local velocity before that
                // prediction (B59A50). m_5E3A7FC5's native bookkeeping does
                // not change the resulting vector.
                if target.block.destination != [0.0; 3]
                    && let Some(mut velocity) = self.world.entity_velocity(site, target.entity)
                {
                    if target.forward_only {
                        if let Some(mut local) = rotation.inverse_point(velocity) {
                            local[2] = local[2].max(0.0);
                            velocity = rotation.place(local);
                        }
                    }
                    block.destination = std::array::from_fn(|axis| {
                        f64::from(
                            block.destination[axis] as f32 + velocity[axis] as f32 * 0.016_f32,
                        )
                    });
                }
            } else if !target.refresh
                && let Some(MoveRequest {
                    params: Behaviour::MoveTo(previous),
                    ..
                }) = self.machine.movements.get(&key)
            {
                block.destination = previous.destination;
                block.surface = previous.surface;
            }
        }
        self.register_movement(key, node, Behaviour::MoveTo(block));
    }

    pub(super) fn begin_flight(&mut self, key: StateKey, node: &Node) {
        // C3D280 defaults absent/failed evaluation to1; a successful null
        // evaluates to0 through ScriptValue_GetFloat, not that default.
        let config = field(&node.fields, "m_2166C07A");
        let control = if config.is_null() {
            1.0
        } else {
            self.evaluate(key.instance, node, config, None)
                .map_or(1.0, |value| expr::to_float(&value) as f32)
        };
        self.register_movement(
            key,
            node,
            Behaviour::Flight(lucy_physics::mover::flight::Flight { control }),
        );
    }

    /// A number field of a `MoveTo`: `unset` when the node has none, None
    /// when it is no number.
    fn move_number(&mut self, id: u16, node: &Node, name: &str, unset: f64) -> Option<f64> {
        let config = field(&node.fields, name);
        if config.is_null() {
            return Some(unset);
        }
        match self.evaluate(id, node, config, None)? {
            Value::Integer(value) => Some(value as f64),
            Value::Float(value) if value.is_finite() => Some(value),
            _ => None,
        }
    }

    /// Hover Jets' per-frame block (`STU_A9C4FF83`, slot 57
    /// `0x7FF789C3BDC0`, common update `0x7FF789C4CA20`): missing/failed
    /// acceleration is zero; missing/failed damping speed is bits
    /// `0x4B18967F` (9,999,999).
    pub(super) fn hover_block(&mut self, key: StateKey, node: &Node) {
        let acceleration =
            match self.evaluate(key.instance, node, field(&node.fields, "m_16882D22"), None) {
                Some(Value::Vector(value)) => value.map(|axis| axis as f32),
                _ => [0.0; 3],
            };
        let config = field(&node.fields, "m_B74245E8");
        let unset = lucy_physics::mover::hover::UNSET_DAMPING_SPEED;
        let damping_speed = if config.is_null() {
            unset
        } else {
            self.evaluate(key.instance, node, config, None)
                .map_or(unset, |value| expr::to_float(&value) as f32)
        };
        self.register_movement(
            key,
            node,
            Behaviour::Hover(Hover {
                acceleration,
                damping_speed,
            }),
        );
    }

    /// Meteor Strike's flight (`STU_6154B909`, `lucy_physics::mover::rise`):
    /// its block as the client's update (`0x7FF789C4CA20`) hands a new
    /// behaviour each frame (slot 57 `0x7FF789C3CDA0`): `m_4999D53A` as a
    /// bool (unset or no value: false), `m_62F6795F` as a float (0), and
    /// `m_2A7E6E17` as a float (unset or no value: −100000).
    pub(super) fn rise_block(&mut self, key: StateKey, node: &Node) {
        let id = key.instance;
        let low = {
            let config = field(&node.fields, "m_4999D53A");
            !config.is_null()
                && self
                    .evaluate(id, node, config, None)
                    .is_some_and(|value| truthy(&value))
        };
        let height = self.move_number(id, node, "m_62F6795F", 0.0).unwrap_or(0.0);
        let unset = f64::from(lucy_physics::mover::rise::UNSET_FLOOR);
        let floor = self
            .move_number(id, node, "m_2A7E6E17", unset)
            .unwrap_or(unset);
        self.register_movement(
            key,
            node,
            Behaviour::Rise(Rise {
                low,
                height: height as f32,
                floor: floor as f32,
            }),
        );
    }

    /// An AI movement state (`STU_ECAEE401`) reads its move goal at its
    /// begin and at each request on its input plug: the point the move-to
    /// goal (`STU_194D744E`, `m_BD2A95EE`) its subgraph plug starts names
    /// becomes its request for the walker; none resolves, none. The client
    /// evaluates the state's own numbers every update (`0x7FF789B92870`:
    /// `m_BDDD203A` at least 0.2, `m_6F4283C8` at least 0.5, `m_888D9442`,
    /// `m_9EE88257`, `m_priority`); what they mean to the native walk is
    /// unknown, so the walker takes the body's own run speed and turning.
    pub(super) fn resolve_ai_move(&mut self, key: StateKey, node: &Node) {
        let id = key.instance;
        let graph = self.graph(id);
        let target = node
            .links("m_subgraphPlug")
            .filter_map(|(position, _)| graph.node(position?))
            .filter(|goal| goal.class == "STU_194D744E")
            .find_map(|goal| {
                match self.evaluate(id, goal, field(&goal.fields, "m_BD2A95EE"), None) {
                    Some(Value::Vector(point))
                        if point.iter().all(|axis| axis.abs() <= MAX_MOVEMENT_AXIS) =>
                    {
                        Some(point)
                    }
                    _ => None,
                }
            });
        match target {
            Some(point) => self.machine.ai_moves.insert(key, point),
            None => self.machine.ai_moves.remove(&key),
        };
    }

    /// The walker's report that the AI movement state's walk is over
    /// (`Component::ai_move_arrived`): the point goes and `m_1B09389D`
    /// runs, while the state is on.
    pub(super) fn ai_move_arrived(&mut self, key: StateKey) -> Result<(), InitFault> {
        if !self
            .state(key)
            .is_some_and(|state| state.active && matches!(state.kind, StateKind::AiMove))
        {
            return Ok(());
        }
        self.machine.ai_moves.remove(&key);
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("AI movement state");
        self.follow(key.instance, node, "m_1B09389D", Some(key), 0)?;
        Ok(())
    }

    /// A config number, or `None` (reported by the evaluator) when it isn't one.
    fn number(&mut self, id: u16, node: &Node, name: &str) -> Option<f64> {
        match self.evaluate(id, node, field(&node.fields, name), None)? {
            Value::Integer(value) => Some(value as f64),
            Value::Float(value) => Some(value),
            _ => {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("movement number"),
                );
                None
            }
        }
    }

    /// Tracer's Blink (`STU_A807207A`, graph `0024` node 3): a dash for the
    /// mover. Of its eleven unnamed configs the server reads two: the
    /// distance `m_6A79BD98` (7.5, the public 7.5 m; Shockwave names its
    /// range the same) and the time `m_162A28FA` (0.1). Assumed, unconfirmed
    /// by the client: the rest (0.7, 1, 1.5, 1, 1, 1, 1 and two conditions on
    /// entity variables `7270`/`7271`) don't change the move. False when a
    /// value isn't a number.
    pub(super) fn dash(&mut self, id: u16, node: &Node) -> Result<bool, InitFault> {
        let (Some(distance), Some(seconds)) = (
            self.number(id, node, "m_6A79BD98"),
            self.number(id, node, "m_162A28FA"),
        ) else {
            return Ok(false);
        };
        self.assume(
            self.site(id, node),
            &node.class,
            "dash m_6A79BD98 m along the input over m_162A28FA s",
        );
        self.machine
            .motions
            .push(Motion::Dash { distance, seconds });
        Ok(true)
    }

    /// A velocity action (`STU_FF3471E9`, run 0x7FF789C3B350): each element
    /// of `m_BC5E91CF`, in order, for the body's next pose
    /// ([`Motion::Velocity`], `lucy_physics::mover::Mover::act_on_velocity`).
    /// A scalar element (`STU_D71F17E2`: add `7104FC1F`, multiply
    /// `1308AA6A`, set `9AF0FA80`, min `748FC65A`, max `EC4841E7`; the clamp
    /// `20E18047` with `m_8AD739CE` lower, default the smallest normal
    /// float, and `m_8213EB22` upper, default the largest) is movement mod
    /// 32 + its channel `m_A9561CA0`; a channel above 3 does nothing
    /// (0x7FF789B42860). A vector element (`STU_9C74F0E2`: add `4635C5E2`,
    /// multiply `D93B3F5E` (unset value 1, 1, 1), set `95A10547`) acts on
    /// channel `m_CFEC5F76` 1..=4; channel 0 starts a mover behaviour that
    /// isn't modelled (no data uses it): refused. Unset values and
    /// priorities (`m_priority`) are 0. False when a value can't be read.
    pub(super) fn velocity_action(&mut self, id: u16, node: &Node) -> Result<bool, InitFault> {
        let mut elements = Vec::new();
        for config in array_field(&node.fields, "m_BC5E91CF") {
            self.spend("velocity element")?;
            let shape = config.get("$").and_then(Json::as_str).unwrap_or("");
            let Some(priority) = self.movement_number(id, node, field(config, "m_priority"), 0.0)
            else {
                return Ok(false);
            };
            let scalar = match shape {
                "STU_7104FC1F" => Some(Operation::Add),
                "STU_1308AA6A" => Some(Operation::Multiply),
                "STU_9AF0FA80" => Some(Operation::Set),
                "STU_748FC65A" => Some(Operation::Minimum),
                "STU_EC4841E7" => Some(Operation::Maximum),
                "STU_20E18047" => Some(Operation::Clamp { upper: 0.0 }),
                _ => None,
            };
            if let Some(mut operation) = scalar {
                let (name, default) = match operation {
                    Operation::Clamp { .. } => ("m_8AD739CE", f64::from(f32::MIN_POSITIVE)),
                    _ => ("m_9B7A63EA", 0.0),
                };
                let Some(value) = self.movement_number(id, node, field(config, name), default)
                else {
                    return Ok(false);
                };
                if let Operation::Clamp { upper } = &mut operation {
                    let config = field(config, "m_8213EB22");
                    let Some(bound) = self.movement_number(id, node, config, f64::from(f32::MAX))
                    else {
                        return Ok(false);
                    };
                    *upper = bound;
                }
                let channel = config.get("m_A9561CA0").and_then(Json::as_u64).unwrap_or(0);
                if channel <= 3 {
                    elements.push(VelocityElement::Modifier(Modifier {
                        index: 32 + channel as u8,
                        operation,
                        value,
                        priority,
                    }));
                }
                continue;
            }
            let (operation, default) = match shape {
                "STU_4635C5E2" => (VectorOperation::Add, [0.0; 3]),
                "STU_D93B3F5E" => (VectorOperation::Multiply, [1.0; 3]),
                "STU_95A10547" => (VectorOperation::Set, [0.0; 3]),
                _ => {
                    self.report(
                        self.site(id, node),
                        Issue::UnsupportedField("velocity element"),
                    );
                    return Ok(false);
                }
            };
            let channel = config.get("m_CFEC5F76").and_then(Json::as_u64).unwrap_or(0);
            if channel == 0 {
                self.report(
                    self.site(id, node),
                    Issue::UnsupportedField("velocity channel 0 (mover behaviour)"),
                );
                return Ok(false);
            }
            let value = field(config, "m_9B7A63EA");
            let value = if value.is_null() {
                default
            } else {
                match self.evaluate(id, node, value, None) {
                    Some(Value::Vector(value)) => value.map(|part| f64::from(part as f32)),
                    Some(_) => {
                        self.report(
                            self.site(id, node),
                            Issue::UnsupportedField("velocity vector"),
                        );
                        return Ok(false);
                    }
                    None => return Ok(false),
                }
            };
            if channel <= 4 {
                elements.push(VelocityElement::Vector {
                    channel: channel as u8,
                    operation,
                    value,
                    priority,
                });
            }
        }
        self.machine
            .motions
            .extend(elements.into_iter().map(Motion::Velocity));
        Ok(true)
    }

    /// Recall's rewind (`STU_41B3FC2B`, graph `001A` state 0): the mover goes
    /// back `m_6B5DA460` seconds of path (variable `1BD5`, 3) in
    /// `m_FAF3B2D3` seconds (variable `00D7`, 0.9), and the state finishes
    /// then, the public 3 s and 0.9 s. Its other configs (0.1, 0.1, variable
    /// `72A3`, 3) are assumed not to change the move.
    ///
    /// Its frames carry the finish time, as the client's begin computes it
    /// (0x7FF7897FD090), and the history to rewind along in frames
    /// (`codecs.rs` `project_rewind`). The client looks `m_6B5DA460`
    /// seconds back in the history it copies, so that history is assumed
    /// to be `m_6B5DA460` seconds, rounded up to whole frames (3 s: 188).
    pub(super) fn begin_rewind(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let id = key.instance;
        let (Some(seconds), Some(duration)) = (
            self.number(id, node, "m_6B5DA460"),
            self.number(id, node, "m_FAF3B2D3"),
        ) else {
            return Ok(());
        };
        self.assume(
            self.site(id, node),
            &node.class,
            "rewind m_6B5DA460 s of path over m_FAF3B2D3 s; frames send m_6B5DA460 s of history",
        );
        self.machine
            .motions
            .push(Motion::Rewind { seconds, duration });
        let delay = (duration.max(0.0) * 1000.0).round() as u64;
        let end_ms = self.machine.now_ms.saturating_add(delay);
        let frames = (seconds.max(0.0) * 1000.0 / FRAME_MS as f64).ceil();
        if let Some(state) = self.state_mut(key) {
            state.kind = StateKind::Rewind {
                end_ms,
                frames: frames.min(f64::from(u16::MAX)) as u16,
            };
        }
        self.post_after(id, delay, Event::Finish(key.raw))
    }

    /// Recall's wind-up container (`STU_54FEB21C`, graph `001A` state 3)
    /// ends only once its variable `m_C7A42E2A` (instance variable `018B`)
    /// is true, and no graph writes it (ow1-preservation, `HANDOFF.md:397-401`):
    /// the server does, at once, so the rewind starts with the press, as
    /// Recall's public 0.9 s and the live-tested server Recall (rewind from
    /// the press, `HANDOFF.md:1426`) have it. When the client ends it is
    /// unverified.
    pub(super) fn end_wind_up(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        match expr::lvalue(field(&node.fields, "m_C7A42E2A")) {
            Ok(Some(target)) => self.write(source_key(id, target), Value::Bool(true))?,
            Ok(None) => return Ok(()),
            Err(error) => {
                self.report(site, Issue::Expression(error));
                return Ok(());
            }
        }
        self.assume(site, &node.class, "the server ends it at once");
        self.post(id, Event::Finish(key.raw))
    }

    /// `STU_54FEB21C`'s other forms (melee `0043` st19, Seismic Slam
    /// `0B27` st37, Reinhardt `007D` st37 and 23 more; codec none): a wait
    /// the server ends. The client's (registration #1722) begin
    /// `0x7FF7897F5A90` posts its event 1 after `m_ED97A97C` seconds (unset:
    /// 0) and that event (`0x7FF7897F5F50`) finishes it only when
    /// `m_7C8AD485` is set and true; unset (the slam's, the melee's), it
    /// waits for the server's frame to end it. The slam's damage, its
    /// shockwave and the end of the ability hang on its end. The server
    /// finishes it after `m_ED97A97C` seconds when `m_7C8AD485` is unset or
    /// true (every use in the data: unset or the constant true).
    /// Assumption: retail's server did the same.
    pub(super) fn begin_server_wait(
        &mut self,
        key: StateKey,
        node: &Node,
    ) -> Result<(), InitFault> {
        let id = key.instance;
        let site = self.site(id, node);
        let condition = field(&node.fields, "m_7C8AD485");
        if !condition.is_null()
            && !self
                .evaluate_quietly(id, node, condition)
                .is_some_and(|value| expr::truthy(&value))
        {
            self.assume(site, &node.class, "stays on: its condition is false");
            return Ok(());
        }
        let timeout = field(&node.fields, "m_ED97A97C");
        let seconds = if timeout.is_null() {
            0.0
        } else {
            self.config_number(id, node, timeout).unwrap_or(0.0)
        };
        self.assume(
            site,
            &node.class,
            "the server finishes it after m_ED97A97C s",
        );
        let delay = ((seconds.max(0.0) * 1000.0) as f32).round() as u64;
        self.post_after(id, delay, Event::Finish(key.raw))
    }
}
