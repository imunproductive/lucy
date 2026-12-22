//! Native possession changes ownership of input, not the body's lifetime.
//! The pilot/tire-caster/copy-caster keeps its exact VM while another body
//! is controlled. No hero's ability or transition is reproduced here.
use super::*;
use lucy_script::vm::{PossessionChange, Site};

#[derive(Clone, Copy)]
struct Hold {
    site: Site,
    body: u32,
    previous: u32,
}

#[derive(Default)]
pub(super) struct Possessions {
    holds: Vec<Hold>,
    bodies: lucy_script::expr::BodyPossession,
}

impl Possessions {
    fn hold(&mut self, change: PossessionChange, current: u32, body: u32) -> bool {
        if self.holds.iter().any(|hold| hold.site == change.site) {
            return false;
        }
        self.holds.push(Hold {
            site: change.site,
            body,
            previous: current,
        });
        true
    }

    fn release(&mut self, site: Site) -> Option<u32> {
        let index = self.holds.iter().position(|hold| hold.site == site)?;
        let hold = self.holds.remove(index);
        if let Some(next) = self.holds.get_mut(index) {
            // Releasing a lower hold must not steal input from a newer one.
            // Its successor restores what was underneath the released hold.
            if next.previous == hold.body {
                next.previous = hold.previous;
            }
            None
        } else {
            Some(hold.previous)
        }
    }
}

/// Only body-local state is swapped; input, controller, transport queues,
/// map snapshots and global revisions stay with the owning player.
#[derive(Default)]
pub(super) struct StoredBody {
    pub(super) body: Option<Body>,
    pub(super) mover: Option<Mover>,
    pub(super) script: Option<BodyScript>,
    death: Option<BodyDeath>,
    plain_vitals: Option<Vitals>,
    health: u64,
    tags: Option<(BodyId, u64, WorldComponent)>,
    script_failed: bool,
    shield: (bool, u64),
    respawn_hero: Option<(u64, SkinTheme)>,
    spawn_room: Option<bool>,
    spawn_view: Option<(BodyId, i32)>,
    teleported: Option<Movement>,
    bound: Option<BodyId>,
}

impl StoredBody {
    fn swap(&mut self, world: &mut WorldDelivery) {
        use std::mem::swap;
        swap(&mut self.body, &mut world.body);
        swap(&mut self.mover, &mut world.mover);
        swap(&mut self.script, &mut world.body_script);
        swap(&mut self.death, &mut world.death);
        swap(&mut self.plain_vitals, &mut world.plain_vitals);
        swap(&mut self.health, &mut world.body_health);
        swap(&mut self.tags, &mut world.body_tags);
        swap(&mut self.script_failed, &mut world.script_failed);
        swap(&mut self.shield, &mut world.shield);
        swap(&mut self.respawn_hero, &mut world.respawn_hero);
        swap(&mut self.spawn_room, &mut world.spawn_room);
        swap(&mut self.spawn_view, &mut world.spawn_view);
        swap(&mut self.teleported, &mut world.teleported);
        swap(&mut self.bound, &mut world.bound);
    }
}

impl WorldDelivery {
    pub fn possession_bodies(&self) -> lucy_script::expr::BodyPossession {
        self.possessions.bodies
    }

    pub fn belongs_to_player(&self, entity: u32) -> bool {
        entity == self.owner || self.owns_body(entity)
    }

    pub fn owns_controller(&self, entity: u32) -> bool {
        entity == self.owner || self.ai.is_some_and(|(ai, _)| ai == entity)
    }

    pub fn body_definition(&self, entity: u32) -> Option<u64> {
        self.body
            .filter(|body| body.id.entity == entity)
            .or_else(|| self.retained.get(&entity)?.body)
            .map(|body| body.definition)
    }

    /// The controlled body first, then independently live retained bodies.
    /// Ownership is explicit because actor IDs do not encode a participant.
    pub fn combat_targets<'a>(
        &'a self,
        scene: &'a PreparedScene,
        team: u8,
    ) -> impl Iterator<Item = PlayerTarget> + 'a {
        let bodies = self.possession_bodies();
        let target = move |parts: BodyParts<'a>| {
            parts.combat_target(scene, self.owner, team, bodies, |hero| {
                self.ai_control(scene.graphs(), hero)
            })
        };
        self.started
            .and_then(|_| target(BodyParts::current(self)))
            .into_iter()
            .chain(
                self.retained
                    .values()
                    .filter_map(move |slot| self.started.and_then(|_| target(slot.parts()))),
            )
    }
    pub(super) fn for_retained(&mut self, mut apply: impl FnMut(&mut Self)) {
        if self.in_body_context || self.retained.is_empty() {
            return;
        }
        let previous_context = self.in_body_context;
        self.in_body_context = true;
        // Move the map, not its bodies or VMs. No allocation and no unsafe
        // aliasing of a body's context with the active body's fields.
        let mut retained = std::mem::take(&mut self.retained);
        for slot in retained.values_mut() {
            slot.swap(self);
            apply(self);
            slot.swap(self);
        }
        self.retained = retained;
        self.finish_body_context(previous_context);
    }

    pub(super) fn on_retained<T>(
        &mut self,
        entity: u32,
        apply: impl FnOnce(&mut Self) -> T,
    ) -> Option<T> {
        let mut slot = self.retained.remove(&entity)?;
        let previous_context = self.in_body_context;
        self.in_body_context = true;
        slot.swap(self);
        let result = apply(self);
        slot.swap(self);
        self.retained.insert(entity, slot);
        self.finish_body_context(previous_context);
        Some(result)
    }

    pub(super) fn script_for(&self, id: BodyId) -> Option<&BodyScript> {
        self.body_script
            .as_ref()
            .filter(|script| script.id == id)
            .or_else(|| {
                self.retained
                    .get(&id.entity)?
                    .script
                    .as_ref()
                    .filter(|script| script.id == id)
            })
    }

    pub(super) fn script_for_mut(&mut self, id: BodyId) -> Option<&mut BodyScript> {
        if self
            .body_script
            .as_ref()
            .is_some_and(|script| script.id == id)
        {
            return self.body_script.as_mut();
        }
        self.retained
            .get_mut(&id.entity)?
            .script
            .as_mut()
            .filter(|script| script.id == id)
    }

    pub fn owns_body(&self, entity: u32) -> bool {
        self.current_body() == Some(entity) || self.retained.contains_key(&entity)
    }

    pub(super) fn selected_hero(&self) -> Option<u64> {
        self.possessions
            .holds
            .first()
            .and_then(|hold| {
                self.retained
                    .get(&hold.previous)?
                    .body
                    .map(|body| body.hero)
            })
            .or_else(|| self.body.map(|body| body.hero))
    }

    pub fn take_possession_changes(&mut self) -> Vec<PossessionChange> {
        let mut changes = self
            .body_script
            .as_mut()
            .map_or_else(Vec::new, |script| script.runtime.take_possession_changes());
        for slot in self.retained.values_mut() {
            if let Some(script) = &mut slot.script {
                changes.extend(script.runtime.take_possession_changes());
            }
        }
        changes
    }

    /// Drop standalone actor delivery bookkeeping without destroying its
    /// entity. Its exact component is now owned by a player body stream.
    pub fn adopt_spawned_entity(&mut self, owner: u32, entity: u32, generation: u64) {
        let arrived = self.created.contains(&entity);
        self.spawned_entities.remove(&entity);
        self.placed_views.forget(entity);
        if self.owner != owner {
            self.others
                .adopt_body(owner, BodyId { entity, generation }, arrived);
        }
        self.remove_stale();
    }

    /// Apply one graph hold/release. A newly adopted actor returns its id
    /// and lifetime so every viewer can transfer standalone bookkeeping.
    #[allow(clippy::too_many_arguments)]
    pub fn change_possession(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        quanta: u32,
        change: PossessionChange,
        actor: Option<crate::spawned::Actor>,
    ) -> io::Result<Option<(u32, u64)>> {
        if !self.owns_controller(change.controller) {
            return Err(invalid("possession change belongs to another controller"));
        }
        let current = self
            .body
            .ok_or_else(|| invalid("possession has no current body"))?;
        let mut adopted = None;
        let target = if let Some(entity) = change.body {
            if self
                .possessions
                .holds
                .iter()
                .any(|hold| hold.site == change.site)
            {
                return Ok(None);
            }
            if !self.owns_body(entity) {
                let actor = actor.ok_or_else(|| invalid("possession body is not live"))?;
                if actor.entity != entity {
                    return Err(invalid("possession actor has the wrong identity"));
                }
                let definition = actor.creation.definition;
                let selected = self.selected_hero().unwrap_or(current.hero);
                let hero_guid = scene.owner_body_hero(definition, selected)?;
                let hero = scene
                    .heroes()
                    .get(hero_guid)
                    .ok_or_else(|| invalid("possession definition has no hero context"))?;
                let movement = actor.create.movement.unwrap_or_default();
                let mover = scene.player_mover_at(
                    definition,
                    viewer.team,
                    actor.world.position,
                    movement.yaw,
                )?;
                let generation = self
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| invalid("player body lifetime exhausted"))?;
                let body = Body {
                    id: BodyId { entity, generation },
                    hero: hero_guid,
                    definition,
                    hero_resource: actor
                        .create
                        .components
                        .iter()
                        .find(|component| component.index == 123)
                        .and_then(|component| component.fields.first())
                        .and_then(Option::as_ref)
                        .and_then(|value| match value {
                            lucy_wire::entity::ComponentValue::Id(hero) => Some(*hero),
                            _ => None,
                        }),
                    filter: actor.world.body_filter,
                    skin: current.skin,
                    team_bit: current.team_bit,
                };
                let runtime = scene.adopt_owner_body_runtime(
                    hero,
                    OwnerBodySpawn {
                        controller: self.owner,
                        entity,
                        body_filter: body.filter,
                        slot: u8::try_from(viewer.slot).map_err(invalid)?,
                        frame: self.input.processed.unwrap_or(tick),
                        pose: mover.pose(),
                        quanta,
                        mode_random: scene.mode_random(),
                        ai: self.ai_control(scene.graphs(), hero_guid),
                        respawn_held: self.mode_held.contains(&RESPAWN_MESSAGE),
                    },
                    actor,
                )?;
                let frame = runtime
                    .snapshot()
                    .ok_or_else(|| invalid("adopted body has no snapshot"))?
                    .now_ms
                    / u64::from(runtime.frame_ms());
                let script = BodyScript::new(
                    body,
                    u32::try_from(frame).map_err(invalid)?,
                    runtime,
                    self.owner,
                    i64::from(viewer.team),
                )?;
                self.generation = generation;
                self.bodies.insert(entity, (generation, Lifetime::Live));
                self.retained.insert(
                    entity,
                    StoredBody {
                        body: Some(body),
                        mover: Some(mover),
                        script: Some(script),
                        ..StoredBody::default()
                    },
                );
                self.adopt_spawned_entity(self.owner, entity, generation);
                adopted = Some((entity, generation));
            }
            self.possessions.hold(change, current.id.entity, entity);
            entity
        } else {
            let Some(previous) = self.possessions.release(change.site) else {
                return Ok(None);
            };
            previous
        };
        if target != current.id.entity {
            let mut next = self
                .retained
                .remove(&target)
                .ok_or_else(|| invalid("previous possessed body is no longer live"))?;
            let mut previous = StoredBody::default();
            previous.swap(self);
            next.swap(self);
            self.retained.insert(current.id.entity, previous);
        }
        let body = self
            .body
            .ok_or_else(|| invalid("possession target has no body"))?;
        let bodies = lucy_script::expr::BodyPossession::new(
            Some(body.id.entity),
            self.possession_bodies().primary(),
        );
        self.sync_possession_bodies(bodies);
        self.bound = None;
        self.spawn_view = None;
        let selected = self.selected_hero().unwrap_or(body.hero);
        if let Some(controller) = &mut self.controller_script {
            controller.possessed(bodies, selected).map_err(invalid)?;
        }
        if adopted.is_some() {
            self.queue_adopted_body(scene)?;
        }
        self.push(Record::new(
            EntityUpdate {
                entity: self.owner,
                operation: Some(Operation::Update(vec![
                    Possession {
                        bodies,
                        hero: selected,
                        skin: (body.skin.guid != 0).then_some(body.skin.guid),
                        wheel: None,
                    }
                    .body_component(),
                ])),
                ..EntityUpdate::default()
            },
            Delivery::Possession(body.id),
        ));
        self.remove_stale();
        Ok(adopted)
    }

    fn queue_adopted_body(&mut self, scene: &PreparedScene) -> io::Result<()> {
        let body = self.body.ok_or_else(|| invalid("adopted body vanished"))?;
        let hero = scene
            .heroes()
            .get(body.hero)
            .ok_or_else(|| invalid("unknown body hero"))?;
        let mover = self
            .mover
            .as_ref()
            .ok_or_else(|| invalid("adopted body has no mover"))?;
        let script = self
            .body_script
            .as_mut()
            .ok_or_else(|| invalid("adopted body has no script"))?;
        let tags = script.runtime.take_target_tags_update();
        let mut create = body_create(
            BodyCreate {
                entity: body.id.entity,
                definition: body.definition,
                hero,
                hero_resource: body.hero_resource,
                filter: script.runtime.filter_word().unwrap_or(body.filter),
                position: mover.pose().position,
                yaw: mover.pose().yaw,
                skin: body.skin,
                health: script.runtime.vitals().map(Vitals::component),
                tags: tags.clone(),
            },
            BodyView::Owner {
                pose: Some(owner_pose(mover.record())),
                leases: script
                    .runtime
                    .projectile_leases()
                    .map_or(&[], ProjectileLeases::blocks),
            },
            scene.pools(),
        );
        if self.created.contains(&body.id.entity) {
            script.stream.create_arrived();
            if let Some(Operation::Create(definition)) = create.operation.take() {
                create.operation = Some(Operation::Update(definition.components));
                create.movement = None;
            }
        }
        if let Some(tags) = tags {
            self.tag_revision += 1;
            self.body_tags = Some((body.id, self.tag_revision, tags));
        }
        self.push(Record::new(create, Delivery::CreateBody(body.id)));
        Ok(())
    }
}

pub(super) struct BodyParts<'a> {
    body: Option<Body>,
    mover: Option<&'a Mover>,
    script: Option<&'a BodyScript>,
    death: Option<BodyDeath>,
    plain_vitals: Option<&'a Vitals>,
    health: u64,
    tags: Option<&'a (BodyId, u64, WorldComponent)>,
}

impl StoredBody {
    pub(super) fn parts(&self) -> BodyParts<'_> {
        BodyParts {
            body: self.body,
            mover: self.mover.as_ref(),
            script: self.script.as_ref(),
            death: self.death,
            plain_vitals: self.plain_vitals.as_ref(),
            health: self.health,
            tags: self.tags.as_ref(),
        }
    }
}

impl<'a> BodyParts<'a> {
    pub(super) fn current(world: &'a WorldDelivery) -> Self {
        Self {
            body: world.body,
            mover: world.mover.as_ref(),
            script: world.body_script.as_ref(),
            death: world.death,
            plain_vitals: world.plain_vitals.as_ref(),
            health: world.body_health,
            tags: world.body_tags.as_ref(),
        }
    }

    pub(super) fn filter_word(&self) -> Option<u64> {
        let body = self.body?;
        let runtime = self
            .script
            .filter(|script| script.id == body.id)
            .map(|script| &*script.runtime);
        let base = runtime
            .and_then(|runtime| runtime.filter_word())
            .unwrap_or(body.filter);
        let vitals = runtime
            .and_then(|runtime| runtime.vitals())
            .or(self.plain_vitals);
        let dead = vitals.map_or_else(
            || self.death.is_some_and(|death| death.body == body.id),
            |vitals| vitals.death().is_some(),
        );
        let shielded = !dead
            && runtime
                .and_then(|runtime| runtime.effects())
                .is_some_and(BodyEffects::invulnerable);
        Some(
            (base & !(crate::scene::DEAD | crate::scene::SHIELDED))
                | if dead { crate::scene::DEAD } else { 0 }
                | if shielded { crate::scene::SHIELDED } else { 0 },
        )
    }

    pub(super) fn combat_target(
        self,
        scene: &PreparedScene,
        owner: u32,
        team: u8,
        possession: lucy_script::expr::BodyPossession,
        ai: impl Fn(u64) -> Option<AiControl>,
    ) -> Option<PlayerTarget> {
        let body = self.body?;
        let mover = self.mover?;
        let runtime = self
            .script
            .filter(|script| script.id == body.id)
            .map(|script| &*script.runtime);
        let vitals = runtime
            .and_then(|runtime| runtime.vitals())
            .or(self.plain_vitals);
        let pose = mover.pose();
        Some(PlayerTarget {
            owner,
            possession,
            body: body.id.entity,
            published_hero: Some(body.hero_resource),
            filter: self.filter_word()?,
            movement_parent: mover.record().parent.map(|parent| parent.entity),
            team,
            pose: scene.body_target(body.definition, pose.position, pose.yaw, mover.crouched()),
            eye_position: scene
                .body_eyes(body.definition)
                .and_then(|_| runtime.and_then(|runtime| runtime.eye_position())),
            dead: self.death.is_some(),
            velocity: Some(pose.velocity),
            health: vitals.map(Vitals::health_snapshot),
            tags: scene.body_tags(body.definition),
            hardpoints: scene.body_hardpoints(body.definition),
            model_frames: runtime
                .and_then(|runtime| runtime.model_frames())
                .or_else(|| scene.body_model_frames(body.definition)),
            ai: ai(body.hero),
            dealt: runtime
                .and_then(|runtime| runtime.effects())
                .map_or_else(Vec::new, |effects| {
                    effects
                        .modifiers()
                        .filter(|modifier| [DAMAGE_DEALT, HEALING_DEALT].contains(&modifier.kind))
                        .cloned()
                        .collect()
                }),
        })
    }

    pub(super) fn view(
        self,
        scene: &'a PreparedScene,
        observed: &impl Fn(BodyId) -> bool,
    ) -> Option<RemoteBody<'a>> {
        let body = self.body?;
        let mover = self.mover?;
        let script = self.script.filter(|script| script.id == body.id);
        let runtime = script.map(|script| &script.runtime);
        let death = self
            .death
            .filter(|death| death.body == body.id)
            .map(|death| RemoteDeath {
                tick: death.tick,
                killer: death.killer,
            });
        let mut pose = mover.pose();
        let mut record = mover.record();
        if death.is_some() {
            pose.flags |= DEAD;
            record.flags |= DEAD;
        }
        Some(RemoteBody {
            id: body.id,
            definition: body.definition,
            hero_resource: body.hero_resource,
            filter: self.filter_word()?,
            hero: scene.heroes().get(body.hero)?,
            gravity: scene.mover(body.definition).gravity_scale,
            skin: body.skin,
            pose,
            record,
            vitals: runtime
                .and_then(|runtime| runtime.vitals())
                .or(self.plain_vitals),
            health: self.health,
            tags: self
                .tags
                .filter(|(id, ..)| *id == body.id)
                .map(|(_, revision, tags)| (*revision, tags)),
            death,
            script: script.filter(|_| observed(body.id)).and_then(|script| {
                let runtime = &script.runtime;
                Some(ObservedScript::new(
                    runtime.encoder(),
                    runtime.snapshot()?,
                    || runtime.observer_activity(),
                    runtime.frame_ms(),
                    &script.observers,
                ))
            }),
        })
    }
}

impl WorldDelivery {
    pub(super) fn sync_possession_bodies(&mut self, bodies: lucy_script::expr::BodyPossession) {
        self.possessions.bodies = bodies;
        if let Some(script) = &mut self.body_script
            && let Err(error) = script.runtime.set_possession_bodies(bodies)
        {
            self.drop_failed_script(&error.to_string());
        }
        self.for_retained(|world| {
            if let Some(script) = &mut world.body_script
                && let Err(error) = script.runtime.set_possession_bodies(bodies)
            {
                world.drop_failed_script(&error.to_string());
            }
        });
    }

    /// Retained bodies still run their clocks and graph messages, but
    /// never consume the controller's input a second time.
    pub fn advance_retained(&mut self, tick: u32) {
        let frame = self.body_script.as_ref().map_or_else(
            || self.input.processed.unwrap_or(tick),
            |script| script.frame,
        );
        self.for_retained(|world| {
            let result = match (&mut world.body_script, &mut world.mover) {
                (Some(script), Some(mover)) if script.frame < frame => script
                    .advance(
                        mover,
                        Command {
                            frame,
                            ..Command::default()
                        },
                        BodyStep::UnposedTimer,
                        None,
                        world.death.is_some(),
                    )
                    .map(drop),
                _ => Ok(()),
            };
            if let Err(error) = result {
                world.drop_failed_script(&error.to_string());
            }
        });
    }

    pub(super) fn retire_retained(&mut self) {
        self.for_retained(|world| {
            if let Some(body) = world.body {
                world.cancel_body_script();
                world.retire_body(body.id);
            }
        });
        self.retained.clear();
        self.possessions = Possessions::default();
    }

    /// A graph's DestroyEntity also applies to a transferred actor. If
    /// it is controlled, release its hold first; destroying a body must
    /// never leave the controller pointing at the removed entity.
    pub fn destroy_possessed_entity(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        quanta: u32,
        entity: u32,
    ) -> io::Result<bool> {
        if !self.owns_body(entity) {
            return Ok(false);
        }
        if self.current_body() == Some(entity) {
            let site = self
                .possessions
                .holds
                .iter()
                .rfind(|hold| hold.body == entity)
                .map(|hold| hold.site)
                .ok_or_else(|| invalid("cannot destroy a controlled body without a prior body"))?;
            self.change_possession(
                scene,
                viewer,
                tick,
                quanta,
                PossessionChange {
                    site,
                    controller: self.owner,
                    body: None,
                },
                None,
            )?;
        }
        if self.current_body() == Some(entity) {
            return Err(invalid("destroyed possession did not restore a prior body"));
        }
        self.on_retained(entity, |world| {
            if let Some(body) = world.body {
                world.cancel_body_script();
                world.retire_body(body.id);
            }
        });
        self.retained.remove(&entity);
        // Other holds may reference the removed body as a lower restore
        // target. Follow its prior-body link rather than a dead identity.
        let previous = self
            .possessions
            .holds
            .iter()
            .find(|hold| hold.body == entity)
            .map(|hold| hold.previous);
        if let Some(previous) = previous {
            self.possessions.holds.retain(|hold| hold.body != entity);
            for hold in &mut self.possessions.holds {
                if hold.previous == entity {
                    hold.previous = previous;
                }
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(graph: u32, instance: u16, body: Option<u32>) -> PossessionChange {
        PossessionChange {
            site: Site {
                entity: 0xa000_0101,
                instance,
                graph,
                node: Some(1),
            },
            controller: 0xa000_0100,
            body,
        }
    }

    #[test]
    fn all_form_graphs_use_the_same_push_pop_policy() {
        for graph in [0x026a, 0x0232, 0x19eb] {
            let mut stack = Possessions::default();
            let request = change(graph, 1, Some(0x9000_0001));
            assert!(stack.hold(request, 0xa000_0101, 0x9000_0001));
            assert!(!stack.hold(request, 0xa000_0101, 0x9000_0001));
            assert_eq!(stack.release(request.site), Some(0xa000_0101));
            assert_eq!(stack.release(request.site), None);
        }
    }

    #[test]
    fn releasing_a_lower_hold_does_not_steal_a_newer_possession() {
        let mut stack = Possessions::default();
        let lower = change(0x026a, 1, Some(2));
        let upper = change(0x19eb, 2, Some(3));
        stack.hold(lower, 1, 2);
        stack.hold(upper, 2, 3);
        assert_eq!(stack.release(lower.site), None);
        assert_eq!(stack.release(upper.site), Some(1));
        assert!(stack.holds.is_empty());
    }
}

impl WorldDelivery {
    pub(super) fn body_outputs<T>(
        &mut self,
        mut take: impl FnMut(&mut dyn OwnerBodyRuntime) -> Vec<T>,
    ) -> Vec<T> {
        let mut output = self
            .body_script
            .as_mut()
            .map_or_else(Vec::new, |script| take(script.runtime.as_mut()));
        for slot in self.retained.values_mut() {
            if let Some(script) = &mut slot.script {
                output.append(&mut take(script.runtime.as_mut()));
            }
        }
        output
    }

    pub(super) fn receive_current_body_message(&mut self, message: &GameMessage) -> bool {
        let Some(script) = &mut self.body_script else {
            return false;
        };
        if let Err(error) = script.runtime.receive_message(
            message.sender,
            message.message,
            message.parameters.clone(),
        ) {
            self.drop_failed_script(&error.to_string());
        }
        true
    }
}

impl WorldDelivery {
    fn finish_body_context(&mut self, previous: bool) {
        self.in_body_context = previous;
        if !previous && std::mem::take(&mut self.stale_after_context) {
            // Culling while a body context is borrowed would mistake the
            // real controlled body's pending frames for a retired lifetime.
            self.remove_stale();
        }
    }

    pub(super) fn filter_revision(&self, entity: u32) -> Option<u64> {
        if self.current_body() == Some(entity) {
            Some(self.shield.1)
        } else {
            self.retained.get(&entity).map(|slot| slot.shield.1)
        }
    }

    pub(super) fn body_bound(&self, id: BodyId) -> bool {
        self.bound == Some(id)
            || (self
                .retained
                .get(&id.entity)
                .is_some_and(|slot| slot.body.is_some_and(|body| body.id == id))
                && self.created.contains(&id.entity))
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    fn body(entity: u32) -> Body {
        Body {
            id: BodyId {
                entity,
                generation: 1,
            },
            filter: crate::scene::BODY_KINDS
                | 1
                | lucy_script::vm::body_category_bits(lucy_script::vm::BodyRole::Hero),
            hero: 7,
            definition: 0,
            hero_resource: Some(7),
            skin: SkinTheme::default(),
            team_bit: 1,
        }
    }

    #[test]
    fn filter_words_preserve_actor_base_bits_and_follow_the_owned_context() {
        let mut world = WorldDelivery::new(0xa000_0100);
        assert_eq!(BodyParts::current(&world).filter_word(), None);
        let actor = Body {
            // This actor has native query routing but no legacy kind65 or
            // hero bit. Neither borrowing nor projecting may invent them.
            filter: 0x80_0000 | 0x1_0000,
            ..body(0x9000_0001)
        };
        let hero = body(0xa000_0101);
        world.body = Some(actor);
        world.retained.insert(
            hero.id.entity,
            StoredBody {
                body: Some(hero),
                ..StoredBody::default()
            },
        );
        assert_eq!(BodyParts::current(&world).filter_word(), Some(actor.filter));
        assert_eq!(
            world
                .on_retained(hero.id.entity, |borrowed| {
                    BodyParts::current(borrowed).filter_word()
                })
                .flatten(),
            Some(hero.filter)
        );
        assert_eq!(BodyParts::current(&world).filter_word(), Some(actor.filter));
        world.death = Some(BodyDeath {
            body: actor.id,
            killer: 0,
            tick: 1,
            died_at: std::time::Duration::ZERO,
            due: None,
            revive_at: None,
        });
        assert_eq!(
            BodyParts::current(&world).filter_word(),
            Some(actor.filter | crate::scene::DEAD)
        );
    }

    #[test]
    fn borrowing_a_retained_context_does_not_cull_the_controlled_bodys_records() {
        let mut world = WorldDelivery::new(0xa000_0100);
        let controlled = body(0xa000_0101);
        let retained = body(0x9000_0001);
        world.body = Some(controlled);
        world.shield = (false, 7);
        world.retained.insert(
            retained.id.entity,
            StoredBody {
                body: Some(retained),
                shield: (false, 9),
                ..StoredBody::default()
            },
        );
        world.push(Record::new(
            EntityUpdate {
                entity: controlled.id.entity,
                ..EntityUpdate::default()
            },
            Delivery::Filter { revision: 7 },
        ));
        world.for_retained(|borrowed| {
            assert_eq!(borrowed.current_body(), Some(retained.id.entity));
            borrowed.remove_stale();
            assert_eq!(borrowed.queued.len(), 1);
        });
        assert_eq!(world.current_body(), Some(controlled.id.entity));
        assert_eq!(
            world.retained[&retained.id.entity].body.unwrap().id,
            retained.id
        );
        assert_eq!(world.queued.len(), 1);
        assert!(!world.in_body_context);
        assert!(!world.stale_after_context);
    }
}
