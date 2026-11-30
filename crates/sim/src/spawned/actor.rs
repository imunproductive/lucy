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
}

impl Actor {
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
        projectile: bool,
        candidates: &mut Vec<TargetCandidate>,
    ) -> io::Result<Self> {
        let definition = graphs.entity_body(creation.definition).ok_or_else(|| {
            io::Error::other(format!(
                "no spawned definition {:016X}",
                creation.definition
            ))
        })?;
        let tags = definition.target_tags.clone();
        let roots = player_roots(definition, &graphs).map_err(io::Error::other)?;
        let variables = player_entity_variables(definition, 0.0, 0.0);
        let team_bit = u8::try_from(team)
            .ok()
            .and_then(|team| team_bit(team).ok())
            .unwrap_or(0);
        let mut world = PlayerWorld::new(Arc::clone(&graphs), owner, entity, team_bit, mode, hero);
        world.body = Some(creation.definition);
        world.actor_owner = Some(owner);
        world.projectile_shooter = projectile.then_some(source.entity);
        world.map_rays = map_rays;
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
        let mut components = vec![
            filter_component(team_bit),
            WireComponent {
                index: 72,
                fields: vec![Some(ComponentValue::Entity(owner))],
            },
        ];
        if world.vitals.maximum() > 0.0 {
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
        Ok(Self {
            entity,
            source,
            creation,
            world,
            create,
            component,
            frame: None,
        })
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
        result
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
