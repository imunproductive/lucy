//! Native possession changes ownership of input, not the body's lifetime.
//! The pilot/tire-caster/copy-caster keeps its exact VM while another body
//! is controlled. No hero's ability or transition is reproduced here.
use super::*;
use crate::spawned::{Attachment, native_frame};
use lucy_script::{
    expr::{BodyPossession, EntityTransform},
    vm::{PossessionChange, PossessionRequest, Site},
};

#[derive(Clone, Copy)]
struct Hold {
    site: Site,
    body: u32,
    previous: u32,
}

/// A `STU_CA861E44` hold: the body the player sees through.
#[derive(Clone, Copy)]
struct ViewHold {
    site: Site,
    body: u32,
    primary: bool,
}

#[derive(Default)]
pub(super) struct Possessions {
    /// The control holds (`STU_5AFB02C7`), the newest last.
    holds: Vec<Hold>,
    views: Vec<ViewHold>,
    /// The body his hero's spawn made, his primary one unless a view hold
    /// names another.
    own: Option<u32>,
    bodies: BodyPossession,
}

impl Possessions {
    pub(super) fn hold(&mut self, site: Site, current: u32, body: u32) -> bool {
        if self.holds.iter().any(|hold| hold.site == site) {
            return false;
        }
        self.holds.push(Hold {
            site,
            body,
            previous: current,
        });
        true
    }

    /// The controller's body relations while he controls `current`. A view
    /// hold counts once its body is his (`owned`): Duplicate's opens in the
    /// frame that makes the copy, before the control that gives it to him.
    fn relations(&self, current: Option<u32>, owned: impl Fn(u32) -> bool) -> BodyPossession {
        let mut held = self.views.iter().rev().filter(|view| owned(view.body));
        let view = held.clone().next().map(|view| view.body);
        let primary = held.find(|view| view.primary).map(|view| view.body);
        BodyPossession::new(current, primary.or(self.own)).with_view(view.or(current))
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
    pub fn possession_bodies(&self) -> BodyPossession {
        self.possessions.bodies
    }

    /// The hero's spawn made `body`: he controls it and it is his own.
    pub(super) fn possess_own(&mut self, body: u32) {
        self.possessions.own = Some(body);
        self.sync_possession_bodies(BodyPossession::same(Some(body)));
    }

    /// His body relations as his holds have them now, given to his scripts;
    /// whether they changed.
    fn refresh_possession(&mut self) -> bool {
        let bodies = self
            .possessions
            .relations(self.current_body(), |body| self.owns_body(body));
        if bodies == self.possessions.bodies {
            return false;
        }
        self.sync_possession_bodies(bodies);
        true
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

    /// Run `apply` with each retained body in turn as the current one.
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

    /// Run `apply` with the retained body `entity` as the current one; none
    /// when he has no such body.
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
        script_among(self.body_script.as_ref(), &self.retained, id)
    }

    /// The running scripts of the player's bodies, the controlled one first.
    pub(super) fn scripts(&self) -> impl Iterator<Item = &BodyScript> {
        self.body_script.iter().chain(
            self.retained
                .values()
                .filter_map(|slot| slot.script.as_ref()),
        )
    }

    /// What his bodies' graphs met that the server leaves out or answers
    /// without knowing (`Unknowns::Tolerate`): each body, graph, node and
    /// the class or issue once. For tests to name the gaps they pass over.
    pub fn content_gaps(&self) -> BTreeSet<(u32, u32, Option<u16>, String)> {
        self.scripts()
            .filter_map(|script| script.runtime.snapshot())
            .flat_map(|snapshot| {
                let assumed = snapshot
                    .assumptions
                    .iter()
                    .map(|item| (item.site, item.class.clone()));
                let refused = snapshot
                    .diagnostics
                    .iter()
                    .map(|item| (item.site, format!("{:?}", item.issue)));
                assumed
                    .chain(refused)
                    .map(|(site, what)| (snapshot.entity, site.graph, site.node, what))
            })
            .collect()
    }

    pub(super) fn scripts_mut(&mut self) -> impl Iterator<Item = &mut BodyScript> {
        self.body_script.iter_mut().chain(
            self.retained
                .values_mut()
                .filter_map(|slot| slot.script.as_mut()),
        )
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

    /// The hero he picked: his own body's, whatever body he controls.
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
        self.scripts_mut()
            .flat_map(|script| script.runtime.take_possession_changes())
            .collect()
    }

    /// Drop standalone actor delivery bookkeeping without destroying its
    /// entity. Its exact component is now owned by a player body stream,
    /// which goes on from the actor's chunk numbers: the client drops a
    /// chunk numbered at or below the last it applied, so a full frame
    /// numbered from 1 again never reached the called mech's scripts, and
    /// the first delta past the old number crashed the game (2026-12-25).
    pub fn adopt_spawned_entity(&mut self, owner: u32, entity: u32, generation: u64) {
        let arrived = self.created.contains(&entity);
        self.spawned_entities.remove(&entity);
        let last = self.placed_views.forget(entity);
        if self.owner != owner {
            self.others
                .adopt_body(owner, BodyId { entity, generation }, arrived, last);
        } else if let Some(script) = self
            .retained
            .get_mut(&entity)
            .and_then(|body| body.script.as_mut())
        {
            script.stream = BodyStream::after(entity, last);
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
        let requested = match change.request {
            PossessionRequest::Control(body) => Some(body),
            PossessionRequest::View { body, primary } => {
                let views = &mut self.possessions.views;
                if views.iter().all(|view| view.site != change.site) {
                    views.push(ViewHold {
                        site: change.site,
                        body,
                        primary,
                    });
                }
                self.view_changed()?;
                return Ok(None);
            }
            PossessionRequest::Release => {
                let views = &mut self.possessions.views;
                if let Some(index) = views.iter().position(|view| view.site == change.site) {
                    views.remove(index);
                    self.view_changed()?;
                    return Ok(None);
                }
                None
            }
        };
        let mut adopted = None;
        let target = if let Some(entity) = requested {
            if self
                .possessions
                .holds
                .iter()
                .any(|hold| hold.site == change.site)
            {
                return Ok(None);
            }
            if !self.owns_body(entity) {
                let mut actor = actor.ok_or_else(|| invalid("possession body is not live"))?;
                if actor.entity != entity {
                    return Err(invalid("possession actor has the wrong identity"));
                }
                // Its graphs may run a frame before it is the current one.
                actor.world.bodies = Some(self.possessions.bodies);
                let definition = actor.creation.definition;
                let selected = self.selected_hero().unwrap_or(current.hero);
                let hero_guid = scene.owner_body_hero(definition, selected)?;
                let hero = scene
                    .heroes()
                    .get(hero_guid)
                    .ok_or_else(|| invalid("possession definition has no hero context"))?;
                let mover = scene.player_mover_at(
                    definition,
                    viewer.team,
                    actor.world.position,
                    actor.world.movement.yaw,
                )?;
                let generation = self
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| invalid("player body lifetime exhausted"))?;
                let body = Body {
                    id: BodyId { entity, generation },
                    hero: hero_guid,
                    definition,
                    birth: Birth::Actor {
                        owner: actor.pet_owner(),
                    },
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
            self.possessions
                .hold(change.site, current.id.entity, entity);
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
            // His client starts predicting it from the records it had.
            if let Some(script) = &mut self.body_script {
                script.open_records(script.frame);
            }
        }
        self.refresh_possession();
        self.bound = None;
        self.spawn_view = None;
        if adopted.is_some() {
            self.queue_adopted_body(scene)?;
        }
        self.publish_possession()?;
        Ok(adopted)
    }

    /// A view hold came or went: his client learns of it when it changed
    /// his relations.
    fn view_changed(&mut self) -> io::Result<()> {
        if self.refresh_possession() {
            self.publish_possession()?;
        }
        Ok(())
    }

    /// Gives his controller's script and his client his body relations.
    fn publish_possession(&mut self) -> io::Result<()> {
        let body = self
            .body
            .ok_or_else(|| invalid("possession target has no body"))?;
        let bodies = self.possession_bodies();
        let selected = self.selected_hero().unwrap_or(body.hero);
        if let Some(controller) = &mut self.controller_script {
            controller.possessed(bodies, selected).map_err(invalid)?;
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
        Ok(())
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
                birth: body.birth,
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

/// The script of exactly the body `id` (an entity and its lifetime) among
/// the controlled body's and the retained ones'.
pub(super) fn script_among<'a>(
    current: Option<&'a BodyScript>,
    retained: &'a BTreeMap<u32, StoredBody>,
    id: BodyId,
) -> Option<&'a BodyScript> {
    current
        .filter(|script| script.id == id)
        .or_else(|| retained.get(&id.entity)?.script.as_ref())
        .filter(|script| script.id == id)
}

/// Put a body where its attachment hangs it: on the root of another body
/// of its player at `parent`, facing the way the graph authored from it.
fn hang(
    mover: &mut Mover,
    attachment: &ModelAttachment,
    parent: Option<&Movement>,
    frame: u32,
    dt: f64,
) -> io::Result<()> {
    Attachment::validate(attachment)?;
    let parent = parent
        .filter(|_| attachment.bone == 0 && attachment.hardpoint.is_none())
        .ok_or_else(|| invalid("a body's attachment to anything but its player's body"))?;
    let root = native_frame(
        EntityTransform::from_position_yaw(parent.position, parent.yaw),
        0,
    );
    mover.attach(
        [attachment.parent, 0],
        &root,
        attachment.offset.map(|axis| axis as f32),
        attachment
            .angle
            .map(|angle| root.authored_facing(angle as f32).0),
        frame,
        dt,
    );
    Ok(())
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
        let mut target =
            scene.body_target(body.definition, pose.position, pose.yaw, mover.crouched());
        if let Some(posed) = runtime.and_then(|runtime| runtime.hit_pose()) {
            target.shapes = Some(crate::hitscan::HitShapes::posed(posed));
        }
        Some(PlayerTarget {
            owner,
            possession,
            body: body.id.entity,
            published_hero: Some(body.hero_resource),
            filter: self.filter_word()?,
            movement_parent: mover.record().parent.map(|parent| parent.entity),
            team,
            pose: target,
            eye_position: scene
                .body_eyes(body.definition)
                .and_then(|_| runtime.and_then(|runtime| runtime.eye_position())),
            dead: self.death.is_some(),
            velocity: Some(lucy_script::vm::BodyVelocity {
                world: pose.velocity,
                stored: mover.record().velocity,
            }),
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
            birth: body.birth,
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
    fn sync_possession_bodies(&mut self, bodies: BodyPossession) {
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

    /// The bodies he doesn't control live on with no input, a frame for
    /// each of the controlled one's: they fall, keep the way their graphs
    /// gave them (the mech Self-Destruct threw) and make their graphs'
    /// moves, but never take his commands a second time. One its graph
    /// hangs on another of his bodies (`STU_72DDE005`: the pilot in the
    /// mech) goes with it.
    pub fn advance_retained(&mut self, scene: &PreparedScene, tick: u32, quanta: u32) {
        if self.retained.is_empty() {
            return;
        }
        let frame = self.body_script.as_ref().map_or_else(
            || self.input.processed.unwrap_or(tick),
            |script| script.frame,
        );
        // Where each of his bodies stands, the ones posed this call last.
        let mut placed: Vec<_> = self
            .mover
            .iter()
            .zip(self.body)
            .chain(
                self.retained
                    .values()
                    .filter_map(|slot| slot.mover.as_ref().zip(slot.body)),
            )
            .map(|(mover, body)| (body.id.entity, mover.pose()))
            .collect();
        self.for_retained(|world| {
            if let Err(error) = world.advance_uncontrolled(scene, frame, quanta, &placed) {
                world.drop_failed_script(&error.to_string());
            }
            if let (Some(mover), Some(body)) = (&world.mover, world.body)
                && let Some(entry) = placed
                    .iter_mut()
                    .find(|(entity, _)| *entity == body.id.entity)
            {
                entry.1 = mover.pose();
            }
        });
    }

    /// The borrowed body's frames up to `frame` with no input
    /// ([`Self::advance_retained`]).
    fn advance_uncontrolled(
        &mut self,
        scene: &PreparedScene,
        frame: u32,
        quanta: u32,
        placed: &[(u32, Movement)],
    ) -> io::Result<()> {
        let (Some(script), Some(mover)) = (&mut self.body_script, &mut self.mover) else {
            return Ok(());
        };
        let dt = f64::from(quanta) / 1_000_000.0;
        // A volley whose actor the room has yet to publish holds this
        // body's clock as it holds the controlled body's.
        while script.frame < frame && !script.output_birth {
            let pose = mover.pose();
            let command = Command {
                frame: script.frame + 1,
                yaw: pose.yaw,
                pitch: pose.pitch,
                ..Command::default()
            };
            if self.death.is_some() {
                let command = Command { frame, ..command };
                script.advance(mover, command, BodyStep::UnposedTimer, None)?;
                break;
            }
            if let Some(attachment) = script.runtime.attachment() {
                let parent = placed
                    .iter()
                    .find(|(entity, _)| *entity == attachment.parent)
                    .map(|(_, pose)| pose);
                hang(mover, &attachment, parent, command.frame, dt)?;
                let hits = script.advance(mover, command, BodyStep::Posed, None)?;
                self.shots.extend(hits);
                continue;
            }
            scene.pose_moving_for(&command, quanta);
            mover.set_peers(&self.blockers);
            let hits = script
                .pose(mover, scene.movement_index(), command, dt, None)
                .map_err(invalid)??;
            self.shots.extend(hits);
        }
        Ok(())
    }

    /// His uncontrolled bodies as his own client sees them move: it
    /// predicts only the one he controls, the others as another player's.
    pub(super) fn retained_movements<'a>(
        &'a self,
        scene: &'a PreparedScene,
        tick: u32,
    ) -> impl Iterator<Item = EntityUpdate> + 'a {
        self.retained.values().filter_map(move |slot| {
            let (body, mover) = (slot.body?, slot.mover.as_ref()?);
            self.created
                .contains(&body.id.entity)
                .then(|| EntityUpdate {
                    entity: body.id.entity,
                    movement: Some(crate::body::remote_movement(
                        mover.record(),
                        tick,
                        scene.mover(body.definition).gravity_scale,
                    )),
                    ..EntityUpdate::default()
                })
        })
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
                    request: PossessionRequest::Release,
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
        self.possessions.views.retain(|view| view.body != entity);
        self.view_changed()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(graph: u32, instance: u16) -> Site {
        Site {
            entity: 0xa000_0101,
            instance,
            graph,
            node: Some(1),
        }
    }

    #[test]
    fn all_form_graphs_use_the_same_push_pop_policy() {
        for graph in [0x026a, 0x0232, 0x19eb] {
            let mut stack = Possessions::default();
            let site = site(graph, 1);
            assert!(stack.hold(site, 0xa000_0101, 0x9000_0001));
            assert!(!stack.hold(site, 0xa000_0101, 0x9000_0001));
            assert_eq!(stack.release(site), Some(0xa000_0101));
            assert_eq!(stack.release(site), None);
        }
    }

    #[test]
    fn releasing_a_lower_hold_does_not_steal_a_newer_possession() {
        let mut stack = Possessions::default();
        let (lower, upper) = (site(0x026a, 1), site(0x19eb, 2));
        stack.hold(lower, 1, 2);
        stack.hold(upper, 2, 3);
        assert_eq!(stack.release(lower), None);
        assert_eq!(stack.release(upper), Some(1));
        assert!(stack.holds.is_empty());
    }

    /// Component 44's three bodies through Duplicate and in D.Va's mech:
    /// the copy is his primary body too and stays his view after its
    /// control ended; the pilot stays primary under the mech.
    #[test]
    fn a_view_hold_names_the_view_and_the_flagged_ones_the_primary_body() {
        const OWN: u32 = 0xa000_0101;
        const FORM: u32 = 0x9000_0001;
        let mut stack = Possessions {
            own: Some(OWN),
            ..Possessions::default()
        };
        let view = |instance, body, primary| ViewHold {
            site: site(0x19eb, instance),
            body,
            primary,
        };
        stack.views = vec![view(1, OWN, true), view(2, FORM, true)];
        assert_eq!(
            stack.relations(Some(OWN), |body| body == OWN),
            BodyPossession::same(Some(OWN)),
            "the copy is not his yet"
        );
        assert_eq!(
            stack.relations(Some(FORM), |_| true),
            BodyPossession::same(Some(FORM))
        );
        assert_eq!(
            stack.relations(Some(OWN), |_| true),
            BodyPossession::new(Some(OWN), Some(FORM)).with_view(Some(FORM)),
            "its control ended first"
        );
        stack.views = vec![view(1, FORM, false)];
        assert_eq!(
            stack.relations(Some(FORM), |_| true),
            BodyPossession::new(Some(FORM), Some(OWN))
        );
        stack.views.clear();
        assert_eq!(
            stack.relations(Some(OWN), |_| true),
            BodyPossession::same(Some(OWN))
        );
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
            birth: Birth::Spawn,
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
