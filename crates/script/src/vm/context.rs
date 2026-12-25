//! Expression context for one instance.

use super::*;

impl<W: World + ?Sized> InstanceContext<'_, W> {
    pub(super) fn read(&mut self, key: VarKey) -> Value {
        if let Some((variable, value)) = self.variable_override
            && key == source_key(self.site.instance, variable)
        {
            return value.clone();
        }
        if !self.reads.contains(&key) {
            self.reads.push(key);
        }
        // Time-varying outputs carry the client's volatile binding flag
        // (+0x29). A Stack inherits it from the values its expression read.
        if self.machine.links.get(&key).is_some_and(|entries| {
            entries.iter().any(|entry| match entry.output {
                LinkValue::Volley(_) | LinkValue::Chase | LinkValue::Cooldown => true,
                LinkValue::Fixed(_) => {
                    self.machine.snapshot.instances[&entry.state.instance].states[&entry.state.raw]
                        .value_volatile
                }
                _ => false,
            })
        }) {
            self.read_volatile = true;
        }
        let below = self.watcher.filter(|watcher| {
            self.machine
                .snapshot
                .instances
                .get(&watcher.instance)
                .and_then(|instance| instance.states.get(&watcher.raw))
                .is_some_and(|state| {
                    matches!(state.kind, StateKind::Stack { .. })
                        && state.linked_variable == Some(key)
                })
        });
        self.machine.value(key, below)
    }
}

impl<W: World + ?Sized> Context for InstanceContext<'_, W> {
    fn variable(&mut self, variable: Variable) -> Value {
        let value = self.read(source_key(self.site.instance, variable));
        // `#27` unwritten is the entity the instance was created with,
        // which the engine holds (the frames carry it in the instance's
        // descriptor, not as a variable).
        if value == Value::Null && variable.scope == Scope::Instance && variable.id == CREATOR {
            return Value::Entity(self.machine.snapshot.instances[&self.site.instance].source);
        }
        value
    }

    /// A scope instance (`vm/scopes.rs`) has no parent here: its first
    /// level is the scope state's instance on another entity, read as it
    /// was when the scope opened.
    fn parent_variable(&mut self, levels: u8, variable: Variable) -> Value {
        let mut id = self.site.instance;
        for level in 0..levels {
            let instance = &self.machine.snapshot.instances[&id];
            let Some((parent, _)) = instance.parent else {
                return match &instance.scope {
                    Some(scope) if level + 1 == levels && variable.scope == Scope::Instance => {
                        scope
                            .parent
                            .get(&variable.id)
                            .cloned()
                            .unwrap_or(Value::Null)
                    }
                    _ => Value::Null,
                };
            };
            id = parent;
        }
        self.read(source_key(id, variable))
    }

    /// The entity of the instance `levels` up: a child instance's parent
    /// runs on this entity; a scope instance's first level up is the scope
    /// state's instance on the entity that opened it (`1DB2` rid15 and
    /// `1DAC` rid28 read `parentEntity1.#23689e`, the Workshop player's,
    /// from their scope on his body).
    fn parent_entity(&mut self, levels: u8) -> Value {
        let mut id = self.site.instance;
        for level in 0..levels {
            let instance = &self.machine.snapshot.instances[&id];
            let Some((parent, _)) = instance.parent else {
                return match &instance.scope {
                    Some(scope) if level + 1 == levels => Value::Entity(scope.source.entity),
                    _ => self.owner(),
                };
            };
            id = parent;
        }
        self.owner()
    }

    fn parameter(&mut self, id: u32) -> Value {
        if id == 10
            && let Some(source) = self.weapon_source
        {
            return Value::Entity(source);
        }
        if let Some(candidate) = &self.candidate {
            return candidate.clone();
        }
        match self.sender {
            Some(sender) if id == MESSAGE_SENDER => Value::Entity(sender),
            _ => self
                .parameters
                .and_then(|parameters| parameters.get(&id))
                .cloned()
                .unwrap_or(Value::Null),
        }
    }

    fn bind_candidate(&mut self, candidate: Option<Value>) -> Option<Option<Value>> {
        Some(std::mem::replace(&mut self.candidate, candidate))
    }

    fn owner(&mut self) -> Value {
        Value::Entity(self.site.entity)
    }

    fn entity_member(&mut self, entity: u32, id: u32) -> Value {
        if entity == self.site.entity {
            self.read(VarKey::Entity(id))
        } else {
            if !self.foreign_reads.contains(&(entity, id)) {
                self.foreign_reads.push((entity, id));
            }
            self.world.entity_variable(entity, id)
        }
    }

    fn ruleset(&mut self, id: u32) -> Value {
        match self.read(VarKey::Entity(id)) {
            Value::Null => self.world.ruleset(id).unwrap_or(Value::Integer(0)),
            value => value,
        }
    }

    fn position(&mut self, entity: u32) -> [f64; 3] {
        self.world.position(entity)
    }

    fn mode_random(&mut self) -> Option<f64> {
        self.read_native = true;
        self.world.mode_random()
    }

    fn match_seed(&mut self) -> Option<i64> {
        self.read_native = true;
        self.world.match_seed()
    }

    /// The script's own entity only: the VM holds its buttons.
    fn button_held(&mut self, entity: u32, button: i64) -> Option<bool> {
        if entity != self.site.entity {
            return None;
        }
        self.read_native = true;
        Some(u8::try_from(button).is_ok_and(|button| self.machine.held_buttons.contains(&button)))
    }

    fn team_size(&mut self, team: i64) -> Option<i64> {
        self.read_native = true;
        self.world.team_size(team)
    }

    fn random_u64(&mut self) -> Option<u64> {
        Some(next_random(&self.machine.random_state))
    }

    /// `STU_FDBB0B67`: the entity's scale, with its Workshop "Start Scaling
    /// Player" override (`#31210e`, `29F4`) read where it lives: the
    /// running entity's own variable, or another entity's through the
    /// world (Zarya's bubble `0256` reads the protected body's,
    /// rid8/rid39/rid40).
    fn body_scale(&mut self, entity: u32) -> Option<f64> {
        self.read_native = true;
        let scale_override = self.entity_member(entity, 31_210);
        self.world.body_scale(self.site, entity, &scale_override)
    }

    fn body_health(
        &mut self,
        entity: u32,
        scope: HealthScope,
        kind: Option<PoolKind>,
        maximum: bool,
    ) -> Option<f64> {
        self.read_native = true;
        // Current total-health reads (9B7648C3, including the 32E6E4D8
        // alias) must also react to a native pool change at this same clock.
        // Polling alone waits for some unrelated future graph event.
        if kind.is_none()
            && !maximum
            && self.watcher.is_some_and(|watcher| {
                !self
                    .machine
                    .native_watchers
                    .get("STU_9B7648C3")
                    .is_some_and(|watchers| watchers.contains(&watcher))
            })
            && !self.natives.iter().any(|class| class == "STU_9B7648C3")
        {
            self.natives.push("STU_9B7648C3".to_owned());
        }
        if entity != self.site.entity {
            return self
                .world
                .listed_health(self.site, entity, scope, kind, maximum);
        }
        self.world.body_health(self.site, scope, kind, maximum)
    }

    fn native(&mut self, config: &Json) -> Option<Value> {
        self.read_native = true;
        let class = config.get("$").and_then(Json::as_str).unwrap_or_default();
        if !self.natives.iter().any(|read| read == class) {
            self.natives.push(class.to_owned());
        }
        let value = self.world.native(self.site, config)?;
        if let Some(answer) = self.world.assumption(class) {
            self.assumed.push((class.to_owned(), answer));
        }
        Some(value)
    }

    fn instance_id(&mut self) -> Option<u16> {
        Some(self.site.instance)
    }

    fn tolerate_unknown(&mut self, what: &str) -> bool {
        if self.world.unknowns() != Unknowns::Tolerate {
            return false;
        }
        self.assumed.push((what.to_owned(), "null"));
        true
    }

    fn workshop_value(&mut self, value: u64) -> Option<Json> {
        self.graphs.workshop_value(value).cloned()
    }

    fn callout_texture(&mut self, action: u64) -> u64 {
        self.graphs.callout_texture(action)
    }

    fn equipped_cosmetic(
        &mut self,
        entity: u32,
        kind: crate::wheel::Cosmetic,
        slot: i64,
    ) -> Option<u64> {
        self.read_native = true;
        self.world.equipped_cosmetic(self.site, entity, kind, slot)
    }

    fn has_target_tag(&mut self, entity: u32, tag: u64) -> Option<bool> {
        self.read_native = true;
        self.world.has_target_tag(self.site, entity, tag)
    }

    fn entities_with_tag(&mut self, tag: u64) -> Option<Vec<u32>> {
        self.read_native = true;
        self.world.entities_with_tag(self.site, tag)
    }

    fn tagged_entities(&mut self) -> Option<Vec<u32>> {
        self.read_native = true;
        self.world.tagged_entities(self.site)
    }

    fn entity_filter_flags(&mut self, entity: u32) -> Option<u64> {
        self.read_native = true;
        self.world.entity_filter_flags(self.site, entity)
    }

    fn body_on_fire(&mut self, entity: u32) -> Option<bool> {
        self.read_native = true;
        self.world.body_on_fire(self.site, entity)
    }

    fn entity_hero(&mut self, entity: u32) -> Option<Option<u64>> {
        self.read_native = true;
        self.world.entity_hero(self.site, entity)
    }

    fn track(&mut self, entity: u32) -> Option<Arc<Track>> {
        self.world.track(self.site, entity)
    }

    /// Recorded under the class, as [`Self::native`] records its reads, so
    /// a change of the participants re-evaluates the readers
    /// (`Component::natives_changed`; the client's dependency channel 2).
    fn participant_bodies(&mut self, primary: bool) -> Option<Vec<u32>> {
        const CLASS: &str = "STU_BD2D717B";
        self.read_native = true;
        if !self.natives.iter().any(|read| read == CLASS) {
            self.natives.push(CLASS.to_owned());
        }
        self.world.participant_bodies(self.site, primary)
    }

    /// The world's answer, then, for this entity's own controller, every
    /// running HeroSelect's limits (`vm/hero_select.rs`): a refusal by
    /// any refuses.
    fn hero_available(&mut self, controller: u32, hero: u64) -> Option<bool> {
        self.read_native = true;
        let allowed = self.world.hero_available(self.site, controller, hero)?;
        if !allowed || controller != self.site.entity {
            return Some(allowed);
        }
        for limits in self.machine.hero_selects.values() {
            if limits.refuses(hero, || self.world.hero_role(self.site, hero))? {
                return Some(false);
            }
        }
        Some(true)
    }

    fn hero_role(&mut self, hero: u64) -> Option<u64> {
        self.read_native = true;
        self.world.hero_role(self.site, hero)
    }

    fn hero_body(&mut self, hero: u64) -> Option<u64> {
        self.read_native = true;
        self.world.hero_body(self.site, hero)
    }

    fn entity_exists(&mut self, entity: u32) -> Option<bool> {
        self.read_native = true;
        if !self.natives.iter().any(|class| class == "STU_E72F6348") {
            self.natives.push("STU_E72F6348".to_owned());
        }
        // The script's own entity exists.
        if entity == self.site.entity {
            return Some(true);
        }
        self.world.entity_exists(self.site, entity)
    }

    fn entity_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.read_native = true;
        self.world.entity_position(self.site, entity)
    }

    fn stored_velocity(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.read_native = true;
        self.world.stored_velocity(self.site, entity)
    }

    fn parent_translation_velocity(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.read_native = true;
        self.world.parent_translation_velocity(self.site, entity)
    }

    fn entity_eye_position(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.read_native = true;
        self.world.entity_eye_position(self.site, entity)
    }

    fn hardpoint(&mut self, entity: u32, hardpoint: u64) -> Option<[f64; 3]> {
        self.read_native = true;
        self.world.hardpoint(self.site, entity, hardpoint)
    }

    fn entity_facing(&mut self, entity: u32) -> Option<[i32; 2]> {
        self.read_native = true;
        self.world.entity_facing(self.site, entity)
    }

    fn entity_yaw(&mut self, entity: u32) -> Option<i32> {
        self.read_native = true;
        self.world.entity_yaw(self.site, entity)
    }

    fn entity_transform(
        &mut self,
        entity: u32,
        bone: Option<u32>,
        hardpoint: Option<u64>,
    ) -> Option<expr::EntityTransform> {
        self.read_native = true;
        self.world
            .entity_transform(self.site, entity, bone, hardpoint)
    }

    fn entity_up(&mut self, entity: u32) -> Option<[f64; 3]> {
        self.read_native = true;
        self.world.entity_up(self.site, entity)
    }

    fn speed_scale(&mut self, entity: u32) -> Option<f64> {
        self.read_native = true;
        self.world.speed_scale(self.site, entity)
    }

    fn body_radius(&mut self, entity: u32) -> Option<f64> {
        self.read_native = true;
        self.world.body_radius(self.site, entity)
    }

    fn fatal_drop(&mut self, start: [f64; 3], end: [f64; 3]) -> Option<bool> {
        self.read_native = true;
        self.world.fatal_drop(self.site, start, end)
    }

    fn scene_point(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        filter: lucy_physics::contact::world::SceneFilter,
    ) -> Option<Option<[f32; 3]>> {
        self.read_native = true;
        self.world.map_rays()?.scene_point(start, end, filter)
    }

    fn map_point(
        &mut self,
        start: [f32; 3],
        end: [f32; 3],
        profile: Option<u64>,
    ) -> Option<Option<[f32; 3]>> {
        self.read_native = true;
        let rays = self.world.map_rays()?;
        let origin = start.map(f64::from);
        let offset: [f64; 3] = std::array::from_fn(|axis| f64::from(end[axis]) - origin[axis]);
        let reach = offset.iter().map(|part| part * part).sum::<f64>().sqrt();
        if reach == 0.0 {
            return Some(None);
        }
        let direction = offset.map(|part| part / reach);
        let hit = rays.cast(Some(self.site.entity), origin, direction, reach, profile)?;
        Some(hit.map(|hit| hit.point.map(|part| part as f32)))
    }

    fn map_supports_mode(&mut self, mode: u64) -> Option<bool> {
        self.read_native = true;
        self.world.map_supports_mode(self.site, mode)
    }

    fn entity_team(&mut self, entity: u32) -> Option<i64> {
        self.read_native = true;
        self.world.entity_team(self.site, entity)
    }

    fn in_entity_volume(&mut self, entity: u32, position: [f64; 3]) -> Option<bool> {
        self.read_native = true;
        self.world.in_entity_volume(self.site, entity, position)
    }

    fn related_entity(&mut self, relation: EntityRelation, entity: u32) -> Option<u32> {
        self.read_native = true;
        // Built-in relation configs bypass Context::native. Record their
        // dependency here as well, so native pointer changes reach stack
        // readers (which are not polled each frame). 69DBE90D reads both
        // component-44 pointers; either change invalidates its readers.
        let classes: &[&str] = match relation {
            EntityRelation::Owner => &["STU_F76C486C"],
            EntityRelation::CurrentPossessor => &["STU_F7262B36"],
            // Their other reader, the hero body of `STU_0165541D` and
            // `STU_CF348C08`, looks at the current one first.
            EntityRelation::PossessedBody => &["STU_0AC15F78", "STU_69DBE90D"],
            EntityRelation::CurrentBody => &["STU_00707E1E", "STU_69DBE90D"],
            EntityRelation::Controller => &["STU_DB742151"],
            // A server-side relation, not an expression native of its own.
            EntityRelation::AiControlEntity => &[],
            EntityRelation::Shooter | EntityRelation::ShotCreator => &["STU_2B2E2F6D"],
            EntityRelation::MovementParent => &["STU_42259244"],
        };
        for &class in classes {
            if !self.natives.iter().any(|read| read == class) {
                self.natives.push(class.to_owned());
            }
        }
        self.world.related_entity(self.site, relation, entity)
    }

    fn controller_is_ai(&mut self, entity: u32) -> Option<bool> {
        self.read_native = true;
        self.world.controller_is_ai(self.site, entity)
    }

    fn ai_parameter(&mut self, entity: u32, identifier: u64) -> Option<Option<f64>> {
        self.read_native = true;
        self.world.ai_parameter(self.site, entity, identifier)
    }

    fn would_stack_to_top(&mut self, variable: Variable, priority: StackPriority) -> Option<bool> {
        let key = source_key(self.site.instance, variable);
        self.read(key);
        Some(self.machine.allows_stack(key, priority, None))
    }

    /// The client keeps each entity's active ForCode and ForCodeSynced
    /// states in a list in the order they began (registry `+0x570`,
    /// `sub_7FF789C1D8B0`) and answers a lookup with the first row of that
    /// identifier, its value config evaluated then in the state's own
    /// instance (`sub_7FF789C5B230`). Here: this component's active states
    /// of the two classes, earliest begun first (instance, then state, on
    /// a tie). The reads of the row's value join this evaluation's, so a
    /// watcher sees the value change.
    fn for_code(&mut self, entity: u32, identifier: u64) -> Option<Value> {
        if entity != self.site.entity {
            return None;
        }
        let (machine, graphs) = (self.machine, self.graphs);
        let mut rows = Vec::new();
        for (&instance, data) in &machine.snapshot.instances {
            let graph = graphs.graph(data.graph)?;
            for (&raw, state) in &data.states {
                if !state.active {
                    continue;
                }
                let node = graph.state(usize::from(raw))?;
                if !matches!(node.class.as_str(), FOR_CODE_SYNCED | FOR_CODE) {
                    continue;
                }
                let row = field(&node.fields, "m_values")
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|row| expr::resource(field(row, "m_identifier")) == Some(identifier));
                if let Some(row) = row {
                    rows.push((state.start_ms, instance, raw, data.graph, node.pos, row));
                }
            }
        }
        let Some(&(_, instance, _, graph, pos, row)) =
            rows.iter().min_by_key(|row| (row.0, row.1, row.2))
        else {
            return Some(Value::Null);
        };
        let mut context = InstanceContext {
            machine,
            graphs,
            world: &mut *self.world,
            site: Site {
                entity,
                instance,
                graph,
                node: Some(pos),
            },
            reads: Vec::new(),
            foreign_reads: Vec::new(),
            parameters: None,
            variable_override: None,
            candidate: None,
            weapon_source: None,
            sender: None,
            watcher: None,
            read_native: false,
            read_volatile: false,
            natives: Vec::new(),
            assumed: Vec::new(),
        };
        let value = expr::evaluate(field(row, "m_value"), &mut context);
        for key in context.reads {
            if !self.reads.contains(&key) {
                self.reads.push(key);
            }
        }
        for key in context.foreign_reads {
            if !self.foreign_reads.contains(&key) {
                self.foreign_reads.push(key);
            }
        }
        self.read_native |= context.read_native;
        self.read_volatile |= context.read_volatile;
        for class in context.natives {
            if !self.natives.contains(&class) {
                self.natives.push(class);
            }
        }
        self.assumed.extend(context.assumed);
        value.ok()
    }
}

/// The component's next random number. SplitMix64 gives each component a
/// reproducible stream without OS calls in graph execution.
pub(super) fn next_random(random_state: &Cell<u64>) -> u64 {
    let state = random_state.get().wrapping_add(0x9e37_79b9_7f4a_7c15);
    random_state.set(state);
    let mixed = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    mixed ^ (mixed >> 31)
}
