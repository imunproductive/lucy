//! One dynamically created entity's authored component and native services.

use std::{io, sync::Arc};

use lucy_physics::mover::platform::AttachmentFrame;
use lucy_script::expr::EntityTransform;
use lucy_script::weapons::DamageTags;
use lucy_script::{
    graph::GraphStore,
    player::PlayerWorld,
    snapshot::{SnapshotEncoder, View},
    vm::{
        BodyRole, Component, DOWNED, EntityCreation, GameMessage, InitFault, MAX_INIT_WORK,
        MapRays, Site, TargetCandidate, Unknowns, World, player_entity_variables, player_roots,
    },
    wire::Value,
};
use lucy_wire::entity::{
    Component as WireComponent, ComponentValue, Create, CreateFrame, FRAME_ZERO_BACK, Movement,
    MovementParent,
};

use crate::{
    map_areas::StatePlace,
    placed_script::{PlacedFrame, ProjectedFrame},
    scene::{DEAD, SHIELDED, body_filter, filter_component, team_bit},
};

#[path = "attachment.rs"]
mod attachment;
pub(crate) use attachment::{Attachment, native_frame};
use attachment::{Pose, Selected};

/// An actor's filter word: its kind and team bits, and the dead and
/// status bits its pools and its graphs give it now. A type 0 status of its
/// graphs (Brigitte's lowered barrier `0EE4` rid33) is taken as 0x4, the
/// one bit the ray profiles deny (inference: the client only applies the
/// word the server sends).
fn filter_word(world: &PlayerWorld) -> u64 {
    let mut word = world.body_filter;
    if world.vitals.death().is_some() {
        word |= DEAD;
    }
    if world.effects.phased_out() {
        word |= SHIELDED;
    }
    word
}

/// A native actor, not a second implementation of its ability graph.
/// Its creation metadata remains available to possession and attachment
/// services; those services must not reconstruct it from the entity id.
pub struct Actor {
    pub entity: u32,
    pub source: Site,
    pub creation: EntityCreation,
    pub world: PlayerWorld,
    pub create: Create,
    pub(super) component: Component,
    pub(super) frame: Option<ProjectedFrame>,
    logged_assumptions: usize,
    logged_diagnostics: usize,
    /// Startup already consumed the birth frame. Message/health processing
    /// can run again in that frame, but its clock must not advance twice.
    last_advanced_frame: u32,
    attachment: Attachment,
}

impl Actor {
    /// Only new records are formatted. The shared sink deduplicates their
    /// graph/node/class across all instances and bodies in this process.
    fn log_content_gaps(&mut self) {
        let Some(snapshot) = self.component.snapshot() else {
            return;
        };
        for item in &snapshot.assumptions[self.logged_assumptions..] {
            crate::body_script::log_assumption(
                item.site.graph,
                item.site.node,
                &item.class,
                item.answer,
            );
        }
        for item in &snapshot.diagnostics[self.logged_diagnostics..] {
            match &item.issue {
                lucy_script::vm::Issue::UnsupportedField(field) => {
                    crate::body_script::log_assumption(
                        item.site.graph,
                        item.site.node,
                        field,
                        "unsupported field; see statescript diagnostic",
                    );
                }
                issue => crate::body_script::log_assumption(
                    item.site.graph,
                    item.site.node,
                    &format!("{issue:?}"),
                    "unsupported graph content",
                ),
            }
        }
        self.logged_assumptions = snapshot.assumptions.len();
        self.logged_diagnostics = snapshot.diagnostics.len();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(
        graphs: Arc<GraphStore>,
        entity: u32,
        source: Site,
        creation: EntityCreation,
        hero: u64,
        team: i64,
        owner: u32,
        mode: u64,
        ruleset: u64,
        tick: u32,
        mode_random: f32,
        unknowns: Unknowns,
        map_rays: Option<Arc<dyn MapRays>>,
        foreign_variables: &Arc<[(u32, lucy_script::wire::Variables)]>,
        filter_bits: u64,
        shot_creator: Option<u32>,
        candidates: &mut Vec<TargetCandidate>,
    ) -> io::Result<Self> {
        let definition = graphs.entity_body(creation.definition).ok_or_else(|| {
            io::Error::other(format!(
                "no spawned definition {:016X}",
                creation.definition
            ))
        })?;
        let pet = definition.pet;
        let hero = crate::body_script::definition_hero(definition, hero)?;
        let hero_body = definition.hero_body;
        let moves = definition.movement;
        let tags = definition.target_tags.clone();
        let roots = player_roots(definition, &graphs).map_err(io::Error::other)?;
        let mut variables = player_entity_variables(definition, 0.0, 0.0);
        if hero_body {
            crate::body_script::extend_native_hero_variables(
                &mut variables,
                &graphs,
                hero,
                mode,
                ruleset,
                None,
            );
        }
        let team_bit = u8::try_from(team)
            .ok()
            .and_then(|team| team_bit(team).ok())
            .unwrap_or(0);
        let mut world = PlayerWorld::new(Arc::clone(&graphs), owner, entity, team_bit, mode, hero);
        world.body_filter |= if hero_body {
            body_filter(BodyRole::Hero, team_bit, false)
        } else {
            filter_bits
        };
        world.bodies = None;
        world.body = Some(creation.definition);
        world.actor_owner = Some(if pet {
            creation.owner.unwrap_or(owner)
        } else {
            0
        });
        world.projectile_shooter = shot_creator.map(|_| source.entity);
        world.shot_creator = shot_creator;
        world.map_rays = map_rays;
        world.map_variables = Some(Arc::clone(foreign_variables));
        world.mode_random = Some(mode_random);
        world.unknowns = unknowns;
        world.position = creation.position.unwrap_or_default();
        let forward = creation
            .forward
            .unwrap_or([0.0, 0.0, 1.0])
            .map(|axis| axis as f32);
        let up = creation
            .up
            .unwrap_or([0.0, 1.0, 0.0])
            .map(|axis| axis as f32);
        let place = StatePlace::new(world.position, crate::path_follower::from_axes(forward, up));
        let initial = Pose::of(
            Movement {
                position: place.position,
                yaw: place.yaw,
                euler_pitch: place.pitch,
                euler_roll: place.roll,
                ..Movement::default()
            },
            None,
        );
        world.position = initial.frame.translation;
        world.model_transform = Some(initial.frame);
        world.movement = initial.movement;
        world.ruleset = ruleset;
        world.pool_types_known = true;
        world.target_tags = tags;
        world.targets = Some(std::mem::take(candidates));
        let started = Component::start(
            graphs,
            entity,
            variables,
            roots,
            tick,
            &mut world,
            MAX_INIT_WORK,
        )
        .and_then(|mut component| {
            component.advance_frame(tick, &mut world)?;
            if world.vitals.maximum() > 0.0 {
                for (id, value) in world.vitals.health_variables() {
                    component.set_entity_variable(id, Value::Float(value), &mut world)?;
                }
            }
            Ok(component)
        });
        *candidates = world.targets.take().unwrap_or_default();
        let component = started.map_err(io::Error::other)?;
        let health = world.vitals.maximum() > 0.0;
        let mut components = Vec::with_capacity(1 + usize::from(pet) + usize::from(health));
        components.push(filter_component(filter_word(&world)));
        if pet {
            components.push(crate::body::pet_owner(creation.owner.unwrap_or(owner)));
        }
        if health {
            components.push(world.vitals.component());
        }
        let mut create = Create::new(creation.definition, components);
        create.position = initial.frame.translation.map(|part| part as f32);
        create.rotation = initial.rotation;
        // Keep flags0: native orientation is parent * stored local quaternion.
        create.movement = moves.then_some(initial.movement);
        create.frame = CreateFrame::Back(FRAME_ZERO_BACK);
        world.vitals.clear_changed();
        let mut actor = Self {
            entity,
            source,
            creation,
            world,
            create,
            component,
            frame: None,
            logged_assumptions: 0,
            logged_diagnostics: 0,
            last_advanced_frame: tick,
            attachment: Attachment::default(),
        };
        actor.log_content_gaps();
        actor.run(candidates, |_, _| Ok(()))?;
        Ok(actor)
    }

    /// Whom its create names as a pet's owner (component 72).
    pub(crate) fn pet_owner(&self) -> Option<u32> {
        let owner = self.create.components.iter().find(|c| c.index == 72)?;
        match owner.fields.first() {
            Some(Some(ComponentValue::Entity(owner))) => Some(*owner),
            _ => None,
        }
    }

    /// The candidate list is lent to one component at a time, rather than
    /// copied for every actor. It is returned even when a graph faults.
    pub(super) fn run(
        &mut self,
        candidates: &mut Vec<TargetCandidate>,
        run: impl FnOnce(&mut Component, &mut PlayerWorld) -> Result<(), InitFault>,
    ) -> io::Result<()> {
        self.world.targets = Some(std::mem::take(candidates));
        let result = run(&mut self.component, &mut self.world)
            .map_err(io::Error::other)
            .and_then(|()| self.update_attachment());
        *candidates = self.world.targets.take().unwrap_or_default();
        self.log_content_gaps();
        result
    }

    pub(super) fn advance_frame(
        &mut self,
        tick: u32,
        candidates: &mut Vec<TargetCandidate>,
    ) -> io::Result<()> {
        if tick == self.last_advanced_frame {
            return Ok(());
        }
        self.run(candidates, |component, world| {
            component.advance_frame(tick, world)
        })?;
        self.last_advanced_frame = tick;
        Ok(())
    }

    pub(super) fn receive(
        &mut self,
        candidates: &mut Vec<TargetCandidate>,
        message: &GameMessage,
    ) -> io::Result<()> {
        self.run(candidates, |component, world| {
            component.receive_message(
                message.sender,
                message.message,
                message.parameters.clone(),
                world,
            )?;
            Ok(())
        })
    }

    pub(super) fn stop(&mut self, candidates: &mut Vec<TargetCandidate>) -> io::Result<()> {
        self.run(candidates, |component, world| {
            let ids: Vec<_> = component
                .snapshot()
                .into_iter()
                .flat_map(|snapshot| snapshot.instances.keys().copied())
                .collect();
            for id in ids {
                component.destroy_instance(id, world)?;
            }
            Ok(())
        })
    }

    /// Query admission is read from this actor's live graph registrations.
    pub(crate) fn native_model_enabled(&mut self) -> io::Result<bool> {
        self.component
            .model_query_enabled(&mut self.world)
            .map_err(io::Error::other)
    }

    /// Its filter word (component 26), for the clients' ray queries and
    /// the server's own.
    pub(crate) fn filter_word(&self) -> u64 {
        filter_word(&self.world)
    }

    /// Combat and replication share this exact component1 pose.
    pub(crate) fn model_frame(&self) -> EntityTransform {
        self.world
            .model_transform
            .expect("actor component1 is initialized before graphs start")
    }

    pub(crate) fn combat_scale(
        &mut self,
        kind: u64,
        tags: &mut DamageTags,
        other: u32,
    ) -> lucy_script::vm::Scaled {
        let passed = self.component.passed_party_filters(
            &mut self.world,
            |world| &world.effects,
            kind,
            other,
        );
        self.world.effects.scale(kind, tags, &passed)
    }

    fn parent_frame(&self, parent: MovementParent) -> io::Result<AttachmentFrame> {
        let site = Site {
            entity: self.entity,
            instance: 0,
            graph: 0,
            node: None,
        };
        let frame = self
            .world
            .entity_transform(site, parent.entity, Some(parent.node), None)
            .ok_or_else(|| {
                io::Error::other(format!(
                    "actor {:08X}: missing attachment parent {:08X} node {:08X}",
                    self.entity, parent.entity, parent.node,
                ))
            })?;
        Ok(native_frame(frame, parent.node))
    }

    /// Called while the shared candidate vector is lent to this world, even
    /// when no graph state changed: the parent can move every simulation tick.
    fn update_attachment(&mut self) -> io::Result<()> {
        let movement = self.world.movement;
        let action = self.component.native_attachment().copied();
        let selected = if let Some(action) = action {
            Attachment::validate(&action)?;
            let point = if action.hardpoint.is_some() {
                self.world
                    .targets
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|target| target.entity == action.parent)
                    .and_then(|target| target.model_frames.as_ref())
                    .and_then(|frames| frames.attachment(action.bone, action.hardpoint))
                    .ok_or_else(|| {
                        io::Error::other(format!(
                            "actor {:08X}: missing native hardpoint {:?} on {:08X}",
                            self.entity, action.hardpoint, action.parent,
                        ))
                    })?
            } else {
                lucy_script::expr::ModelAttachmentPoint {
                    bone: action.bone,
                    translation: [0.0; 3],
                }
            };
            let parent = MovementParent {
                entity: action.parent,
                node: point.bone,
            };
            Some(Selected {
                action,
                parent,
                frame: self.parent_frame(parent)?,
                offset: std::array::from_fn(|i| {
                    (action.offset[i] as f32) + (point.translation[i] as f32)
                }),
            })
        } else {
            None
        };
        let previous = match selected.as_ref() {
            Some(selected) if selected.action.angle.is_none() => None,
            Some(selected) if movement.parent == Some(selected.parent) => Some(selected.frame),
            _ => movement
                .parent
                .map(|parent| self.parent_frame(parent))
                .transpose()?,
        };
        let pose = self.attachment.solve(
            movement,
            self.world.position,
            selected,
            previous,
            self.component.now_ms(),
        );
        tracing::debug!(
            target: "lucy::actor_pose",
            entity = self.entity,
            script_ms = self.component.now_ms(),
            parent_root = ?pose.movement.parent.and_then(|parent| {
                self.world
                    .targets
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .find(|target| target.entity == parent.entity)
                    .and_then(|target| target.transform)
            }),
            parent = ?pose.movement.parent,
            local_position = ?pose.movement.position,
            local_yaw = pose.movement.yaw,
            local_pitch = pose.movement.euler_pitch,
            local_roll = pose.movement.euler_roll,
            world_rows = ?pose.frame.rows,
            world_position = ?pose.frame.translation,
            world_rotation = ?pose.rotation,
            "native actor attachment pose"
        );
        self.world.position = pose.frame.translation;
        self.world.model_transform = Some(pose.frame);
        self.world.movement = pose.movement;
        self.create.position = pose.frame.translation.map(|part| part as f32);
        self.create.rotation = pose.rotation;
        // Component 28's state, for the definitions that have one.
        if let Some(movement) = &mut self.create.movement {
            *movement = pose.movement;
        }
        Ok(())
    }

    /// The update that brings its pools and its filter word to the clients,
    /// when either changed. It carries both: a newer update replaces one
    /// that has not arrived (`WorldDelivery::queue_health`).
    pub(super) fn refresh_health(
        &mut self,
        candidates: &mut Vec<TargetCandidate>,
    ) -> io::Result<Option<lucy_wire::entity::EntityUpdate>> {
        if self.world.vitals.has_changed() {
            self.publish_health(candidates)?;
        } else if self.sent_component(26) == Some(&filter_component(self.filter_word())) {
            return Ok(None);
        }
        let mut components = Vec::with_capacity(2);
        components.extend(self.sent_component(51).cloned());
        let filter = filter_component(self.filter_word());
        *self
            .create
            .components
            .iter_mut()
            .find(|component| component.index == 26)
            .expect("actor create always includes its filter") = filter.clone();
        components.push(filter);
        Ok(Some(lucy_wire::entity::EntityUpdate {
            entity: self.entity,
            operation: Some(lucy_wire::entity::Operation::Update(components)),
            ..lucy_wire::entity::EntityUpdate::default()
        }))
    }

    /// A component as its create has it now.
    fn sent_component(&self, index: u8) -> Option<&WireComponent> {
        self.create
            .components
            .iter()
            .find(|component| component.index == index)
    }

    /// Changed pools reach its graphs, then its create.
    fn publish_health(&mut self, candidates: &mut Vec<TargetCandidate>) -> io::Result<()> {
        self.run(candidates, |component, world| {
            for (id, value) in world.vitals.health_variables() {
                component.set_entity_variable(id, Value::Float(value), world)?;
            }
            component.set_entity_variable(
                478,
                Value::Bool(world.vitals.death().is_some()),
                world,
            )?;
            if let Some(downed) = world.effects.downed(&world.vitals) {
                component.set_entity_variable(DOWNED, Value::Bool(downed), world)?;
            }
            component.run_now(world)
        })?;
        self.world.vitals.clear_changed();
        let health = self.world.vitals.cumulative_component();
        if let Some(component) = self.create.components.iter_mut().find(|c| c.index == 51) {
            *component = health;
        } else {
            self.create.components.push(health);
        }
        Ok(())
    }

    pub(super) fn project(&mut self, encoder: &SnapshotEncoder<'_>) -> io::Result<()> {
        let snapshot = self
            .component
            .snapshot()
            .ok_or_else(|| io::Error::other("spawned actor has no snapshot"))?;
        let projected = encoder
            .project(snapshot, View::Observer)
            .map_err(io::Error::other)?;
        if self
            .frame
            .as_ref()
            .is_some_and(|(known, _)| *known == projected)
        {
            return Ok(());
        }
        let serial = self.frame.as_ref().map_or(1, |(_, frame)| frame.serial + 1);
        let frame = PlacedFrame::new(encoder, &projected, serial).map_err(io::Error::other)?;
        self.frame = Some((projected, frame));
        Ok(())
    }

    pub fn frame(&self) -> Option<&PlacedFrame> {
        self.frame.as_ref().map(|(_, frame)| frame)
    }

    pub(crate) fn projected_frame(&self) -> Option<&ProjectedFrame> {
        self.frame.as_ref()
    }

    pub fn into_parts(mut self) -> (Component, PlayerWorld) {
        // Possession hands pose authority to the body mover. Its subsequent
        // position/yaw queries must not retain this actor producer's last pose.
        self.world.model_transform = None;
        (self.component, self.world)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor_at(frame: u32, pet: bool) -> Actor {
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&serde_json::json!({
                    "version": 1, "graphs": [], "bodies": {}, "missing": [],
                    "entities": { "0x0400000000001234": {
                        "hero": null, "name": "clock", "graphs": [], "pet": pet,
                        "manager": null, "weapons": [], "target_tags": []
                    }}
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        Actor::start(
            graphs,
            0x8f00_0042,
            Site {
                entity: 0xa000_0101,
                instance: 1,
                graph: 1,
                node: None,
            },
            EntityCreation {
                definition: 0x0400_0000_0000_1234,
                ..EntityCreation::default()
            },
            0,
            0,
            0xa000_0100,
            0,
            0,
            frame,
            0.0,
            Unknowns::Refuse,
            None,
            &Arc::from([]),
            0,
            None,
            &mut Vec::new(),
        )
        .unwrap()
    }

    #[test]
    fn the_birth_frame_is_advanced_exactly_once() {
        let mut actor = actor_at(42, false);
        actor.advance_frame(42, &mut Vec::new()).unwrap();
        assert_eq!(actor.last_advanced_frame, 42);
        // Birth frame42 already consumed42*16+15=687ms, not merely its
        // start. Rejecting frame41 proves the same component kept that clock.
        let error = actor.advance_frame(41, &mut Vec::new()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "statescript frame 41 starts before 687 ms"
        );
    }

    #[test]
    fn an_older_frame_still_fails_after_the_next_frame() {
        let mut actor = actor_at(42, false);
        actor.advance_frame(43, &mut Vec::new()).unwrap();
        // The next frame consumed43*16+15=703ms. Only duplicate current
        // frames are skipped; stale frames retain the VM's exact error.
        let error = actor.advance_frame(42, &mut Vec::new()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "statescript frame 42 starts before 703 ms"
        );
    }

    #[test]
    fn native_owner_component_requires_the_authored_pet_capability() {
        let pet = actor_at(42, true);
        assert_eq!(
            pet.create
                .components
                .iter()
                .map(|component| component.index)
                .collect::<Vec<_>>(),
            [26, 72],
        );
        assert_eq!(
            pet.create.components[1].fields,
            [Some(ComponentValue::Entity(0xa000_0100))],
        );
        assert_eq!(pet.world.actor_owner, Some(0xa000_0100));

        let non_pet = actor_at(42, false);
        assert_eq!(
            non_pet
                .create
                .components
                .iter()
                .map(|component| component.index)
                .collect::<Vec<_>>(),
            [26],
        );
        assert_eq!(non_pet.world.actor_owner, Some(0));
    }
}
