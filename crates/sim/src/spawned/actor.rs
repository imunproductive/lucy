//! One dynamically created entity's authored component and native services.

use std::{io, sync::Arc};

use lucy_script::{
    graph::GraphStore,
    player::PlayerWorld,
    snapshot::{ProjectedSnapshot, SnapshotEncoder, View},
    vm::{
        Component, EntityCreation, GameMessage, InitFault, MAX_INIT_WORK, MapRays, Site,
        TargetCandidate, player_entity_variables, player_roots,
    },
    wire::Value,
};
use lucy_wire::entity::{
    Component as WireComponent, ComponentValue, Create, CreateFrame, FRAME_ZERO_BACK, Movement,
};

use crate::{
    map_areas::StatePlace,
    placed_script::PlacedFrame,
    scene::{filter_component, team_bit},
};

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
    pub(super) frame: Option<(ProjectedSnapshot, PlacedFrame)>,
    logged_assumptions: usize,
    logged_diagnostics: usize,
    /// Startup already consumed the birth frame. Message/health processing
    /// can run again in that frame, but its clock must not advance twice.
    last_advanced_frame: u32,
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
        map_rays: Option<Arc<dyn MapRays>>,
        foreign_variables: &Arc<[(u32, lucy_script::wire::Variables)]>,
        projectile: bool,
        candidates: &mut Vec<TargetCandidate>,
    ) -> io::Result<Self> {
        let definition = graphs.entity_body(creation.definition).ok_or_else(|| {
            io::Error::other(format!(
                "no spawned definition {:016X}",
                creation.definition
            ))
        })?;
        let pet = definition.pet;
        let tags = definition.target_tags.clone();
        let roots = player_roots(definition, &graphs).map_err(io::Error::other)?;
        let variables = player_entity_variables(definition, 0.0, 0.0);
        let team_bit = u8::try_from(team)
            .ok()
            .and_then(|team| team_bit(team).ok())
            .unwrap_or(0);
        let mut world = PlayerWorld::new(Arc::clone(&graphs), owner, entity, team_bit, mode, hero);
        world.body = Some(creation.definition);
        world.actor_owner = Some(if pet {
            creation.owner.unwrap_or(owner)
        } else {
            0
        });
        world.projectile_shooter = projectile.then_some(source.entity);
        world.map_rays = map_rays;
        world.map_variables = Some(Arc::clone(foreign_variables));
        world.mode_random = Some(mode_random);
        world.position = creation.position.unwrap_or_default();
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
                for (id, value) in [
                    (253, world.vitals.total()),
                    (1732, world.vitals.total()),
                    (1737, world.vitals.maximum()),
                ] {
                    component.set_entity_variable(id, Value::Float(value), &mut world)?;
                }
            }
            Ok(component)
        });
        *candidates = world.targets.take().unwrap_or_default();
        let component = started.map_err(io::Error::other)?;
        let health = world.vitals.maximum() > 0.0;
        let mut components = Vec::with_capacity(1 + usize::from(pet) + usize::from(health));
        components.push(filter_component(team_bit));
        if pet {
            components.push(WireComponent {
                index: 72,
                fields: vec![Some(ComponentValue::Entity(
                    creation.owner.unwrap_or(owner),
                ))],
            });
        }
        if health {
            components.push(world.vitals.component());
        }
        let mut create = Create::new(creation.definition, components);
        create.position = world.position.map(|part| part as f32);
        let forward = creation
            .forward
            .unwrap_or([0.0, 0.0, 1.0])
            .map(|axis| axis as f32);
        let up = creation
            .up
            .unwrap_or([0.0, 1.0, 0.0])
            .map(|axis| axis as f32);
        create.rotation = crate::path_follower::from_axes(forward, up);
        let place = StatePlace::new(world.position, create.rotation);
        // Component 28/31-backed models take their initial transform from
        // the create's movement state, as ordinary bodies/placeables do.
        create.movement = Some(Movement {
            position: place.position,
            yaw: place.yaw,
            euler_pitch: place.pitch,
            euler_roll: place.roll,
            ..Movement::default()
        });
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
        };
        actor.log_content_gaps();
        Ok(actor)
    }

    /// The candidate list is lent to one component at a time, rather than
    /// copied for every actor. It is returned even when a graph faults.
    pub(super) fn run(
        &mut self,
        candidates: &mut Vec<TargetCandidate>,
        run: impl FnOnce(&mut Component, &mut PlayerWorld) -> Result<(), InitFault>,
    ) -> Result<(), InitFault> {
        self.world.targets = Some(std::mem::take(candidates));
        let result = run(&mut self.component, &mut self.world);
        *candidates = self.world.targets.take().unwrap_or_default();
        self.log_content_gaps();
        result
    }

    pub(super) fn advance_frame(
        &mut self,
        tick: u32,
        candidates: &mut Vec<TargetCandidate>,
    ) -> Result<(), InitFault> {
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
    ) -> Result<(), InitFault> {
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

    pub(super) fn stop(&mut self, candidates: &mut Vec<TargetCandidate>) -> Result<(), InitFault> {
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

    pub(super) fn refresh_health(
        &mut self,
        candidates: &mut Vec<TargetCandidate>,
    ) -> io::Result<Option<lucy_wire::entity::EntityUpdate>> {
        if !self.world.vitals.has_changed() {
            return Ok(None);
        }
        self.run(candidates, |component, world| {
            for (id, value) in [
                (253, world.vitals.total()),
                (1732, world.vitals.total()),
                (1737, world.vitals.maximum()),
            ] {
                component.set_entity_variable(id, Value::Float(value), world)?;
            }
            component.set_entity_variable(478, Value::Bool(world.vitals.total() <= 0.0), world)?;
            component.run_now(world)
        })
        .map_err(io::Error::other)?;
        self.world.vitals.clear_changed();
        let health = self.world.vitals.cumulative_component();
        if let Some(component) = self.create.components.iter_mut().find(|c| c.index == 51) {
            *component = health.clone();
        } else {
            self.create.components.push(health.clone());
        }
        let mut components = vec![health];
        let flags = lucy_script::vm::World::entity_filter_flags(
            &self.world,
            Site {
                entity: self.entity,
                instance: 0,
                graph: 0,
                node: None,
            },
            self.entity,
        )
        .ok_or_else(|| io::Error::other("actor's own filter word is unavailable"))?;
        let cached_filter = self
            .create
            .components
            .iter_mut()
            .find(|component| component.index == 26)
            .expect("actor create always includes its filter");
        if cached_filter.fields.first() != Some(&Some(ComponentValue::Id(flags))) {
            let filter = filter_component(flags);
            *cached_filter = filter.clone();
            components.push(filter);
        }
        Ok(Some(lucy_wire::entity::EntityUpdate {
            entity: self.entity,
            operation: Some(lucy_wire::entity::Operation::Update(components)),
            ..lucy_wire::entity::EntityUpdate::default()
        }))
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
        let bits = encoder.full(&projected).map_err(io::Error::other)?;
        let serial = self.frame.as_ref().map_or(1, |(_, frame)| frame.serial + 1);
        self.frame = Some((
            projected,
            PlacedFrame {
                serial,
                bits: Arc::new(bits),
            },
        ));
        Ok(())
    }

    pub fn frame(&self) -> Option<&PlacedFrame> {
        self.frame.as_ref().map(|(_, frame)| frame)
    }

    pub fn into_parts(self) -> (Component, PlayerWorld) {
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
            None,
            &Arc::from([]),
            false,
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
