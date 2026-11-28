//! Native dynamic entities, running their own authored roots. Body graph
//! creations and projectile-created actors share the same runtime and
//! cleanup; the match supplies native transform/ownership and routes the
//! graphs' outputs, rather than implementing each hero's ability again.

use std::{collections::BTreeMap, io, sync::Arc};

use lucy_script::{
    codecs::CodecTable,
    graph::GraphStore,
    mode::EVERY_ENTITY,
    player::EntityChange,
    snapshot::SnapshotEncoder,
    vm::{
        AuraChange, EntityCreation, GameMessage, HealthChange, MapRays, MessageEnd, OwnedEntity,
        PlayRequest, Site, TargetCandidate, TrackedStat, Unknowns,
    },
};

use crate::{
    placed_script::PlacedFrame,
    projectiles::{FIELD_ENTITY, ShotKey},
};

mod actor;
pub use actor::Actor;

/// Initial graph indexes retained for projectile admission. Runtime roots
/// and bindings come from the complete definition in GraphStore.
pub type SpawnGraphs = BTreeMap<u64, Vec<u32>>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ServerFlight {
    pub shot: ShotKey,
    pub hero: u64,
    pub definition: u64,
    pub position: [f64; 3],
}

struct Spawned {
    shot: Option<ShotKey>,
    projectile: bool,
    actor: Actor,
}

/// One match's native actor registry. Candidate data is shared by moving
/// one vector through the worlds, not copied once per actor.
pub struct SpawnedEntities {
    graphs: Arc<GraphStore>,
    codecs: CodecTable,
    spawn_graphs: Arc<SpawnGraphs>,
    geometry: Arc<crate::spawn_geometry::SpawnGeometry>,
    mode: u64,
    ruleset: u64,
    mode_random: f32,
    map_rays: Option<Arc<dyn MapRays>>,
    candidates: Vec<TargetCandidate>,
    spawned: Vec<Spawned>,
    failed: Vec<ShotKey>,
    ended: Vec<ShotKey>,
    ended_flights: Vec<ShotKey>,
    auras: Vec<AuraChange>,
    messages: Vec<GameMessage>,
    message_ends: Vec<MessageEnd>,
    stats: Vec<TrackedStat>,
    health_changes: Vec<HealthChange>,
    plays: Vec<PlayRequest>,
    foreign_variables: Arc<[(u32, lucy_script::wire::Variables)]>,
    health_updates: Vec<lucy_wire::entity::EntityUpdate>,
}

impl SpawnedEntities {
    pub fn new(
        graphs: Arc<GraphStore>,
        spawn_graphs: Arc<SpawnGraphs>,
        geometry: Arc<crate::spawn_geometry::SpawnGeometry>,
        mode: u64,
        ruleset: u64,
        mode_random: f32,
        map_rays: Option<Arc<dyn MapRays>>,
    ) -> Self {
        Self {
            graphs,
            codecs: CodecTable::client(),
            spawn_graphs,
            geometry,
            mode,
            ruleset,
            mode_random,
            map_rays,
            candidates: Vec::new(),
            spawned: Vec::new(),
            failed: Vec::new(),
            ended: Vec::new(),
            ended_flights: Vec::new(),
            auras: Vec::new(),
            messages: Vec::new(),
            message_ends: Vec::new(),
            stats: Vec::new(),
            health_changes: Vec::new(),
            plays: Vec::new(),
            foreign_variables: Arc::from([]),
            health_updates: Vec::new(),
        }
    }

    pub fn owned_by(&self, body: u32) -> Vec<OwnedEntity> {
        self.spawned
            .iter()
            .filter(|item| item.actor.source.entity == body)
            .map(|item| OwnedEntity {
                entity: item.actor.entity,
                projectile: item.projectile,
            })
            .collect()
    }

    pub fn entity_variables(&self) -> Vec<(u32, lucy_script::wire::Variables)> {
        self.spawned
            .iter()
            .filter_map(|item| {
                item.actor
                    .component
                    .snapshot()
                    .map(|snapshot| (item.actor.entity, snapshot.entity_variables()))
            })
            .collect()
    }

    pub fn set_foreign_variables(
        &mut self,
        variables: &Arc<[(u32, lucy_script::wire::Variables)]>,
    ) {
        self.foreign_variables = Arc::clone(variables);
        for item in &mut self.spawned {
            let actor = &mut item.actor;
            if actor
                .world
                .map_variables
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, variables))
            {
                continue;
            }
            let previous = actor.world.map_variables.replace(Arc::clone(variables));
            if let Err(error) = actor.run(&mut self.candidates, |component, world| {
                component.foreign_snapshot_changed(
                    previous.as_deref().unwrap_or(&[]),
                    variables,
                    world,
                )
            }) {
                eprintln!(
                    "spawned actor {:08X} foreign snapshot failed: {error}",
                    actor.entity
                );
            }
        }
    }

    pub fn actors(&self) -> impl Iterator<Item = &Actor> {
        self.spawned.iter().map(|item| &item.actor)
    }

    /// Native services mutate the existing actor world; no second runtime
    /// is constructed for damage, healing or physics.
    pub fn actors_mut(&mut self) -> impl Iterator<Item = &mut Actor> {
        self.spawned.iter_mut().map(|item| &mut item.actor)
    }

    /// Run a native query against each existing actor with the shared
    /// candidate buffer lent to its world, without cloning it per actor.
    pub(crate) fn try_for_each_actor(
        &mut self,
        mut visit: impl FnMut(&mut Actor) -> io::Result<()>,
    ) -> io::Result<()> {
        for item in &mut self.spawned {
            item.actor.world.targets = Some(std::mem::take(&mut self.candidates));
            let result = visit(&mut item.actor);
            self.candidates = item
                .actor
                .world
                .targets
                .take()
                .expect("native actor query preserves its lent candidates");
            result?;
        }
        Ok(())
    }

    pub(crate) fn with_actor<R>(
        &mut self,
        entity: u32,
        visit: impl FnOnce(&mut Actor) -> R,
    ) -> Option<R> {
        let actor = &mut self
            .spawned
            .iter_mut()
            .find(|item| item.actor.entity == entity)?
            .actor;
        actor.world.targets = Some(std::mem::take(&mut self.candidates));
        let result = visit(actor);
        self.candidates = actor
            .world
            .targets
            .take()
            .expect("native actor query preserves its lent candidates");
        Some(result)
    }

    /// Transfer a live native component to possession without ending or
    /// restarting any of its instances.
    pub fn take_actor(&mut self, entity: u32) -> Option<Actor> {
        let index = self
            .spawned
            .iter()
            .position(|item| item.actor.entity == entity && item.shot.is_none())?;
        Some(self.spawned.remove(index).actor)
    }

    /// Apply native damage using the caller's pool policy, then deliver
    /// the ordinary graph damage/death messages on this exact component.
    /// Graph-owned actors drain pools without inventing a native death rule.
    pub fn damage_actor(
        &mut self,
        entity: u32,
        source: lucy_script::vitals::Death,
        tags: lucy_script::weapons::DamageTags,
        direction: Option<[f64; 3]>,
        loadout: Option<u64>,
        apply: impl FnOnce(&mut lucy_script::vitals::Vitals) -> lucy_script::vitals::Damage,
    ) -> Option<lucy_script::vitals::Damage> {
        let actor = &mut self
            .spawned
            .iter_mut()
            .find(|item| item.actor.entity == entity)?
            .actor;
        let damage = apply(&mut actor.world.vitals);
        if damage.dealt <= 0.0 {
            return Some(damage);
        }
        let (message, mut parameters) =
            crate::combat::damage_message(source.killer, damage.dealt, tags, direction);
        let death = damage
            .killed
            .then(|| crate::combat::death_message(source.killer, false, loadout, tags, &[], None));
        if let Some((_, death)) = &death {
            parameters.extend(death.clone());
        }
        let result = actor.run(&mut self.candidates, |component, world| {
            for (id, value) in [
                (253, world.vitals.total()),
                (1732, world.vitals.total()),
                (1737, world.vitals.maximum()),
            ] {
                component.set_entity_variable(id, lucy_script::wire::Value::Float(value), world)?;
            }
            component.set_entity_variable(
                478,
                lucy_script::wire::Value::Bool(world.vitals.death().is_some()),
                world,
            )?;
            component.receive_message(source.killer, message, parameters, world)?;
            if let Some((message, parameters)) = death {
                component.receive_message(source.killer, message, parameters, world)?;
            }
            Ok(())
        });
        if let Err(error) = result {
            eprintln!("spawned actor {entity:08X} damage message failed: {error}");
        }
        Some(damage)
    }

    pub(crate) fn replicated_actors(&self) -> impl Iterator<Item = &Actor> {
        self.spawned
            .iter()
            .filter(|item| item.shot.is_none())
            .map(|item| &item.actor)
    }

    /// A native projectile contact creates an actor through the same
    /// allocator, roots and replication path as a graph's creation node.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_contact(
        &mut self,
        tick: u32,
        source: Site,
        creation: EntityCreation,
        hero: u64,
        team: i64,
        owner: u32,
    ) -> Option<u32> {
        let entity = lucy_script::player::allocate_entity()?;
        self.start(
            entity, source, creation, hero, team, owner, tick, None, false,
        )
        .then_some(entity)
    }

    /// Consume requests in graph order: a create followed by its removal
    /// never escapes as an immortal orphan.
    pub fn change_entities(&mut self, tick: u32, changes: impl IntoIterator<Item = EntityChange>) {
        self.apply_entity_changes(tick, changes);
        self.settle(tick);
    }

    fn apply_entity_changes(&mut self, tick: u32, changes: impl IntoIterator<Item = EntityChange>) {
        for change in changes {
            match change {
                EntityChange::Create {
                    entity,
                    source,
                    creation,
                    hero,
                    team,
                    owner,
                } => {
                    if self.spawned.iter().any(|item| item.actor.entity == entity) {
                        continue;
                    }
                    self.start(
                        entity, source, creation, hero, team, owner, tick, None, false,
                    );
                }
                EntityChange::Destroy(entity) => {
                    if let Some(index) = self
                        .spawned
                        .iter()
                        .position(|item| item.actor.entity == entity)
                    {
                        self.remove(index);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start(
        &mut self,
        entity: u32,
        source: Site,
        creation: EntityCreation,
        hero: u64,
        team: i64,
        owner: u32,
        tick: u32,
        shot: Option<ShotKey>,
        projectile: bool,
    ) -> bool {
        let filter_bits = self.geometry.query_filter_bits(creation.definition);
        match Actor::start(
            Arc::clone(&self.graphs),
            entity,
            source,
            creation,
            hero,
            team,
            owner,
            self.mode,
            self.ruleset,
            tick,
            self.mode_random,
            self.map_rays.clone(),
            &self.foreign_variables,
            filter_bits,
            projectile,
            &mut self.candidates,
        ) {
            Ok(actor) => {
                self.spawned.push(Spawned {
                    shot,
                    projectile,
                    actor,
                });
                true
            }
            Err(error) => {
                eprintln!(
                    "spawned entity {entity:08X} of {:08X} did not start: {error}",
                    source.entity
                );
                if let Some(shot) = shot {
                    self.failed.push(shot);
                }
                false
            }
        }
    }

    pub(crate) fn advance(
        &mut self,
        tick: u32,
        candidates: Vec<TargetCandidate>,
        opened: impl IntoIterator<Item = (ShotKey, u32, [f64; 3])>,
        flights: &[ServerFlight],
        mut next_id: impl FnMut() -> u32,
    ) {
        self.candidates = candidates;
        let mut index = 0;
        while index < self.spawned.len() {
            let item = &mut self.spawned[index];
            if item.projectile {
                let flight = flights.iter().find(|flight| Some(flight.shot) == item.shot);
                let Some(flight) = flight else {
                    self.remove(index);
                    continue;
                };
                item.actor.world.position = flight.position;
            }
            let result = item.actor.advance_frame(tick, &mut self.candidates);
            if let Err(error) = result {
                eprintln!("spawned actor {:08X} stopped: {error}", item.actor.entity);
                self.remove(index);
            } else {
                index += 1;
            }
        }
        self.failed
            .retain(|shot| flights.iter().any(|flight| flight.shot == *shot));
        for (shot, entity, position) in opened {
            self.start_shot(shot, entity, FIELD_ENTITY, position, 0, tick, false);
        }
        for flight in flights {
            if self
                .spawned
                .iter()
                .any(|item| item.shot == Some(flight.shot))
                || self.failed.contains(&flight.shot)
                || !self.spawn_graphs.contains_key(&flight.definition)
            {
                continue;
            }
            self.start_shot(
                flight.shot,
                next_id(),
                flight.definition,
                flight.position,
                flight.hero,
                tick,
                true,
            );
        }
        for item in &mut self.spawned {
            match item.actor.refresh_health(&mut self.candidates) {
                Ok(Some(update)) => self.health_updates.push(update),
                Ok(None) => {}
                Err(error) => eprintln!(
                    "spawned actor {:08X} health update failed: {error}",
                    item.actor.entity,
                ),
            }
        }
        self.settle(tick);
        let encoder =
            SnapshotEncoder::new(&self.graphs, &self.codecs).with_unknowns(Unknowns::for_build());
        for item in &mut self.spawned {
            if let Err(error) = item.actor.project(&encoder) {
                eprintln!(
                    "spawned actor {:08X} cannot project: {error}",
                    item.actor.entity
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_shot(
        &mut self,
        shot: ShotKey,
        entity: u32,
        definition: u64,
        position: [f64; 3],
        hero: u64,
        tick: u32,
        projectile: bool,
    ) {
        let source = Site {
            entity: shot.0.entity,
            instance: 0,
            graph: 0,
            node: None,
        };
        let body = self
            .candidates
            .iter()
            .find(|body| body.entity == source.entity);
        let team = body.and_then(|body| body.team).map_or(-1, i64::from);
        let owner = body
            .and_then(|body| body.player.or(body.controller))
            .unwrap_or(source.entity & !0xff);
        self.start(
            entity,
            source,
            EntityCreation {
                definition,
                position: Some(position),
                ..EntityCreation::default()
            },
            hero,
            team,
            owner,
            tick,
            Some(shot),
            projectile,
        );
    }

    fn drain(&mut self, actor: &mut Actor) {
        self.auras.extend(actor.world.take_aura_changes());
        self.messages.extend(actor.world.take_messages());
        self.message_ends.extend(actor.world.take_message_ends());
        self.stats.extend(actor.world.take_tracked_stats());
        self.health_changes
            .extend(actor.world.take_health_changes());
        self.plays.extend(actor.world.take_play_requests());
    }

    fn remove(&mut self, index: usize) {
        let mut item = self.spawned.remove(index);
        if let Err(error) = item.actor.stop(&mut self.candidates) {
            eprintln!(
                "spawned actor {:08X} cleanup failed: {error}",
                item.actor.entity
            );
        }
        self.drain(&mut item.actor);
        if let Some(shot) = item.shot {
            if item.projectile {
                self.ended_flights.push(shot);
            } else {
                self.ended.push(shot);
            }
        }
    }

    fn settle(&mut self, tick: u32) {
        loop {
            let mut changes = Vec::new();
            for item in &mut self.spawned {
                changes.extend(item.actor.world.take_entity_changes());
                self.auras.extend(item.actor.world.take_aura_changes());
                self.messages.extend(item.actor.world.take_messages());
                self.message_ends
                    .extend(item.actor.world.take_message_ends());
                self.stats.extend(item.actor.world.take_tracked_stats());
                self.health_changes
                    .extend(item.actor.world.take_health_changes());
                self.plays.extend(item.actor.world.take_play_requests());
            }
            if changes.is_empty() {
                break;
            }
            self.apply_entity_changes(tick, changes);
        }
    }

    pub(crate) fn end_unless(&mut self, live: &[ShotKey]) {
        let mut index = 0;
        while index < self.spawned.len() {
            let item = &self.spawned[index];
            if !item.projectile && item.shot.is_some_and(|shot| !live.contains(&shot)) {
                self.remove(index);
            } else {
                index += 1;
            }
        }
    }

    pub(crate) fn take_ended(&mut self) -> Vec<ShotKey> {
        std::mem::take(&mut self.ended)
    }
    pub(crate) fn take_ended_flights(&mut self) -> Vec<ShotKey> {
        std::mem::take(&mut self.ended_flights)
    }
    pub fn take_auras(&mut self) -> Vec<AuraChange> {
        std::mem::take(&mut self.auras)
    }
    pub fn take_messages(&mut self) -> (Vec<GameMessage>, Vec<MessageEnd>) {
        (
            std::mem::take(&mut self.messages),
            std::mem::take(&mut self.message_ends),
        )
    }
    pub fn take_tracked_stats(&mut self) -> Vec<TrackedStat> {
        std::mem::take(&mut self.stats)
    }
    pub fn take_health_changes(&mut self) -> Vec<HealthChange> {
        std::mem::take(&mut self.health_changes)
    }
    pub fn take_health_updates(&mut self) -> Vec<lucy_wire::entity::EntityUpdate> {
        std::mem::take(&mut self.health_updates)
    }
    pub fn take_play_requests(&mut self) -> Vec<PlayRequest> {
        for item in &mut self.spawned {
            self.plays.extend(item.actor.world.take_play_requests());
        }
        std::mem::take(&mut self.plays)
    }

    /// Dispatch onto the existing target component, including actors
    /// whose definition starts no graph until its creator plays one.
    pub fn play_script(&mut self, request: &PlayRequest, tick: u32) -> bool {
        let Some(item) = self
            .spawned
            .iter_mut()
            .find(|item| item.actor.entity == request.target)
        else {
            return false;
        };
        if let Err(error) = item.actor.run(&mut self.candidates, |component, world| {
            component.play_script(request, world)?;
            Ok(())
        }) {
            eprintln!("spawned actor {:08X} play failed: {error}", request.target);
        }
        self.settle(tick);
        true
    }
    pub fn runs(&self, entity: u32) -> bool {
        self.spawned.iter().any(|item| item.actor.entity == entity)
    }
    pub fn entities(&self) -> Vec<u32> {
        self.actors().map(|actor| actor.entity).collect()
    }

    pub fn receive_message(&mut self, message: &GameMessage) {
        for item in &mut self.spawned {
            if message.target == item.actor.entity || message.target == EVERY_ENTITY {
                if let Err(error) = item.actor.receive(&mut self.candidates, message) {
                    eprintln!(
                        "spawned actor {:08X} message failed: {error}",
                        item.actor.entity
                    );
                }
            }
        }
    }

    pub fn end_message(&mut self, end: &MessageEnd) {
        for item in &mut self.spawned {
            if end.target == item.actor.entity {
                if let Err(error) = item.actor.run(&mut self.candidates, |component, world| {
                    component.end_message(end.sender, end.message, world)
                }) {
                    eprintln!(
                        "spawned actor {:08X} message end failed: {error}",
                        item.actor.entity
                    );
                }
            }
        }
    }

    pub(crate) fn frame(&self, shot: ShotKey) -> Option<&PlacedFrame> {
        self.spawned
            .iter()
            .find(|item| item.shot == Some(shot) && !item.projectile)?
            .actor
            .frame()
    }
    pub(crate) fn flight_frames(&self) -> impl Iterator<Item = (ShotKey, &PlacedFrame)> {
        self.spawned
            .iter()
            .filter(|item| item.projectile)
            .filter_map(|item| Some((item.shot?, item.actor.frame()?)))
    }
    pub(crate) fn flight_speeds(&self) -> impl Iterator<Item = (ShotKey, f64)> + '_ {
        self.spawned
            .iter()
            .filter(|item| item.projectile)
            .filter_map(|item| Some((item.shot?, item.actor.world.projectile_speed)))
    }
}

#[cfg(test)]
mod tests {
    use lucy_script::{vm::AuraSource, wire::Value};

    use super::*;
    use crate::{
        projectiles::{FIELD_FIRST, ProjectileToken},
        replication::BodyId,
    };

    fn body(entity: u32, team: u8, feet: [f64; 3]) -> TargetCandidate {
        TargetCandidate {
            entity,
            team: Some(team),
            dead: false,
            controller: Some(entity & !0xff),
            player: Some(entity & !0xff),
            ai: false,
            ai_control: None,
            feet,
            height: 1.8,
            radius: 0.4,
            yaw: 0.0,
            tags: None,
            health: None,
            hardpoints: None,
            transform: None,
            model_frames: None,
            spawned: Vec::new(),
            movement_parent: None,
        }
    }

    /// Winston00FA creates01C3, then plays00FC with parameter0044=700
    /// and0494=8. The pool belongs to that same created component, not
    /// to a replacement body or a hero-specific Rust barrier object.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn a_native_actor_accepts_its_creators_pool_graph_on_the_existing_component() {
        const SOURCE: u32 = 0xa000_0101;
        const ACTOR: u32 = 0x8f00_0042;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let mut spawned =
            SpawnedEntities::new(graphs, Arc::default(), Arc::default(), 0, 0, 0.0, None);
        let foreign: Arc<[(u32, lucy_script::wire::Variables)]> = Arc::from([(
            SOURCE,
            lucy_script::wire::Variables::from([(253, Value::Float(100.0))]),
        )]);
        spawned.set_foreign_variables(&foreign);
        let site = Site {
            entity: SOURCE,
            instance: 1,
            graph: 0x00fa,
            node: Some(22),
        };
        spawned.change_entities(
            0,
            [EntityChange::Create {
                entity: ACTOR,
                source: site,
                creation: EntityCreation {
                    definition: 0x0400_0000_0000_01c3,
                    position: Some([1.0, 2.1, 3.0]),
                    ..EntityCreation::default()
                },
                hero: 0x02e0_0000_0000_0009,
                team: 0,
                owner: SOURCE & !0xff,
            }],
        );
        assert_eq!(spawned.entities(), [ACTOR]);
        assert!(Arc::ptr_eq(
            spawned
                .actors()
                .next()
                .unwrap()
                .world
                .map_variables
                .as_ref()
                .unwrap(),
            &foreign,
        ));
        assert!(spawned.play_script(
            &PlayRequest {
                target: ACTOR,
                graph: 0x00fc,
                variables: lucy_script::wire::Variables::new(),
                parameters: vec![
                    (0x0a40_0000_0000_0044, Value::Integer(700)),
                    (0x0a40_0000_0000_0494, Value::Float(8.0)),
                ],
                creator: SOURCE,
                caller: SOURCE,
                policy: 0,
                site,
            },
            0
        ));
        spawned.advance(0, vec![body(SOURCE, 0, [1.0, 2.0, 3.0])], [], &[], || {
            panic!("a native-created bubble needs no projectile identity")
        });
        let actor = spawned.actors().next().unwrap();
        assert_eq!(actor.entity, ACTOR);
        assert_eq!(actor.world.vitals.total(), 700.0);
        assert_eq!(actor.world.vitals.maximum(), 700.0);
        assert!(
            actor
                .component
                .snapshot()
                .unwrap()
                .instances
                .values()
                .any(|instance| instance.graph == 0x00fc)
        );
        assert!(
            actor
                .create
                .components
                .iter()
                .any(|component| component.index == 51)
        );
        let health = spawned.take_health_updates();
        assert_eq!(health.len(), 1);
        assert_eq!(health[0].entity, ACTOR);
    }

    /// Soldier: 76's Biotic Field on its graph `0258`: at its opening it
    /// puts `025F` on himself and his ally within 5 m of the point 1 m
    /// above it (TrackTargets `#422`, `m_05BE62DD`), not on the enemy 2 m
    /// away nor the ally 8 m away, with `0258`'s heal a second (`#420`, 35
    /// for a human owner) and seconds (`#567`, 5), dealt by the field. Its
    /// observer frame goes from the start: st2 (the ring, counter 1), st3
    /// (the canister), st5 (fading) and st8 (`0EEB.025` to its owner's
    /// player entity, `STU_0340A42A`), with the sync variables `#420`,
    /// `#567`, `#422`, `#375` (the targets) and `#2712`. A frame `F` runs
    /// the events due in its 16 ms (`Component::advance_frame`), so st1's
    /// Wait (`#567 - 0.5` = 4.5 s) ends st5 in frame 281 (4496-4511 ms), a
    /// new frame without st5; st4's 0.5 s later (5 s) the field removes
    /// itself in frame 312 (4992-5007 ms), which takes both auras off and
    /// ends its shot. At its opening rid14 counts "Biotic Fields Deployed"
    /// (`035C`) once for `STU_0340A42A(owner())`: Soldier: 76's player
    /// entity, whose stats the match credits.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_field_runs_its_graph_from_aura_to_removal() {
        const SOLDIER: u32 = 0x1000_0010;
        const ALLY: u32 = 0x1000_0110;
        const OPEN: u32 = 100;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let mut fields = SpawnedEntities::new(
            Arc::clone(&graphs),
            Arc::default(),
            Arc::default(),
            0,
            0,
            0.0,
            None,
        );
        let shot = (
            BodyId {
                entity: SOLDIER,
                generation: 1,
            },
            ProjectileToken::server(1),
        );
        let candidates = |fields: &SpawnedEntities| {
            let mut soldier = body(SOLDIER, 1, [0.0; 3]);
            soldier.spawned = fields.owned_by(SOLDIER);
            vec![
                soldier,
                body(ALLY, 1, [3.0, 0.0, 0.0]),
                body(0x1000_0210, 2, [0.0, 0.0, 2.0]),
                body(0x1000_0310, 1, [8.0, 0.0, 0.0]),
            ]
        };
        fields.advance(
            OPEN,
            candidates(&fields),
            [(shot, FIELD_FIRST, [0.0; 3])],
            &[],
            || unreachable!("no flight"),
        );
        let source = AuraSource {
            entity: FIELD_FIRST,
            instance: 1,
            state: 7,
            activation: 1,
        };
        let apply = |target| AuraChange::Apply {
            source: Some(source),
            target,
            aura: 0x04a0_0000_0000_025f,
            instigator: FIELD_FIRST,
            creator: FIELD_FIRST,
            parameters: vec![
                (0x0a40_0000_0000_002a, Value::Float(35.0)),
                (0x0a40_0000_0000_002b, Value::Integer(5)),
            ],
        };
        assert_eq!(fields.take_auras(), [apply(SOLDIER), apply(ALLY)]);
        assert_eq!(
            fields.take_tracked_stats(),
            [TrackedStat {
                stats: vec![0x0860_0000_0000_035c],
                amount: 1.0,
                targets: vec![SOLDIER & !0xff],
            }]
        );
        let projected = |fields: &SpawnedEntities| fields.spawned[0].actor.frame.clone().unwrap().0;
        let states = |fields: &SpawnedEntities| -> Vec<u16> {
            let projected = projected(fields);
            assert_eq!(projected.instance(1), Some((0x0258, None)));
            (0..64)
                .filter(|&state| projected.state(1, state).is_some())
                .collect()
        };
        assert_eq!(fields.frame(shot).map(|frame| frame.serial), Some(1));
        assert_eq!(states(&fields), [2, 3, 5, 8]);
        assert_eq!(
            projected(&fields).instance_variable(1, 375),
            Some(&Value::Array(vec![
                Value::Entity(SOLDIER),
                Value::Entity(ALLY)
            ]))
        );
        let mut changed = Vec::new();
        let mut ended = None;
        for tick in OPEN + 1..OPEN + 400 {
            fields.advance(tick, candidates(&fields), [], &[], || {
                unreachable!("no flight")
            });
            let serial = fields.frame(shot).map(|frame| frame.serial);
            if serial.is_some_and(|serial| serial > 1 + changed.len() as u64) {
                assert_eq!(states(&fields), [2, 3, 8], "{tick}");
                changed.push(tick - OPEN);
            }
            let auras = fields.take_auras();
            if !fields.take_ended().is_empty() {
                let remove = |target| AuraChange::Remove { source, target };
                assert_eq!(auras, [remove(SOLDIER), remove(ALLY)]);
                ended = Some(tick - OPEN);
                break;
            }
            assert!(auras.is_empty(), "{tick}: {auras:?}");
        }
        assert_eq!(changed, [281]);
        assert_eq!(ended, Some(312));
        assert!(fields.owned_by(SOLDIER).is_empty());
    }

    /// One of Moira's Biotic Orbs, for [`orb_spends_its_pool`].
    struct Orb {
        definition: u64,
        graph: u32,
        /// The other body's team: Moira's (1) for the healing orb.
        team: u8,
        aura: u64,
        rate: Value,
        heal: bool,
        /// The 50s its pool takes.
        pool: usize,
        /// Its speed scale state `STU_D3F71FCF`.
        slow: u16,
    }

    /// A Biotic Orb on its graph as its flight carries it 1 m above Moira:
    /// spawned where the flight is, it puts its aura (`002A` its rate a
    /// second) on the other body 2 m away at once (the healing orb only on
    /// a hurt ally), the orb itself the applier. With a target, its
    /// BooleanSwitch on `#375` begins `STU_D3F71FCF(0.275)`: its frame
    /// (which the clients' copies of the orb take, as the client begins
    /// this remote state only from the server's frames) holds it, and its
    /// flight slows to 0.275. It counts what its aura dealt (`0012.025`
    /// damage dealt, `0044.025` healing done) against its pool of 200 or
    /// 300 × `#12619`/`#12618` (Moira's ruleset defaults, 1.0, read through
    /// its shooter `STU_2B2E2F6D`), and once it is spent it removes itself,
    /// which ends its flight, and tells its shooter (`060E.025`).
    fn orb_spends_its_pool(orb: Orb) {
        use lucy_content::maps::{PRACTICE_RANGE_MODE, PRACTICE_RANGE_RULESET};
        const MOIRA: u32 = 0x1000_0010;
        const MOIRA_HERO: u64 = 0x02e0_0000_0000_01a2;
        const OTHER: u32 = 0x1000_0210;
        const ORB: u32 = 0xa00f_0000;
        const ORB_DONE: u64 = 0x0240_0000_0000_060e;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let spawn_graphs = Arc::new(SpawnGraphs::from([(orb.definition, vec![orb.graph])]));
        let mut spawned = SpawnedEntities::new(
            Arc::clone(&graphs),
            spawn_graphs,
            Arc::default(),
            PRACTICE_RANGE_MODE,
            PRACTICE_RANGE_RULESET,
            0.0,
            None,
        );
        let shot = (
            BodyId {
                entity: MOIRA,
                generation: 1,
            },
            ProjectileToken::server(1),
        );
        let candidates = |spawned: &SpawnedEntities| {
            let mut moira = body(MOIRA, 1, [0.0; 3]);
            moira.spawned = spawned.owned_by(MOIRA);
            moira.health = Some([200.0, 200.0]);
            let mut other = body(OTHER, orb.team, [2.0, 0.0, 0.0]);
            other.health = Some([100.0, 200.0]);
            vec![moira, other]
        };
        let flight = [ServerFlight {
            shot,
            hero: MOIRA_HERO,
            definition: orb.definition,
            position: [0.0, 1.0, 0.0],
        }];
        spawned.advance(100, candidates(&spawned), [], &flight, || ORB);
        assert_eq!(
            spawned.owned_by(MOIRA),
            [OwnedEntity {
                entity: ORB,
                projectile: true
            }]
        );
        let auras = spawned.take_auras();
        let [
            AuraChange::Apply {
                target,
                aura,
                instigator,
                parameters,
                ..
            },
        ] = auras.as_slice()
        else {
            panic!("one aura: {auras:?}");
        };
        assert_eq!((*target, *aura, *instigator), (OTHER, orb.aura, ORB));
        assert_eq!(parameters, &[(0x0a40_0000_0000_002a, orb.rate)]);
        let frame = &spawned.spawned[0].actor.frame.as_ref().unwrap().0;
        assert!(frame.state(1, orb.slow).is_some());
        assert_eq!(
            spawned.flight_speeds().collect::<Vec<_>>(),
            [(shot, f64::from(0.275_f32))]
        );
        let last = 100 + orb.pool as u32;
        for tick in 101..=last {
            let dealt = if orb.heal {
                lucy_script::ultimate::Dealt::Healing
            } else {
                lucy_script::ultimate::Dealt::Damage { critical: false }
            };
            let (message, parameters) = lucy_script::ultimate::dealt_message(
                OTHER,
                50.0,
                &lucy_script::weapons::DamageTags::NONE,
                dealt,
                &[],
            );
            spawned.receive_message(&GameMessage {
                sender: ORB,
                target: ORB,
                message,
                parameters,
            });
            spawned.advance(tick, candidates(&spawned), [], &flight, || ORB);
            let (messages, _) = spawned.take_messages();
            let ended = spawned.take_ended_flights();
            if tick < last {
                assert!(messages.is_empty() && ended.is_empty(), "{tick}");
                continue;
            }
            assert_eq!(ended, [shot]);
            let [done] = messages.as_slice() else {
                panic!("{messages:?}");
            };
            assert_eq!((done.message, done.target), (ORB_DONE, MOIRA));
        }
        assert!(spawned.owned_by(MOIRA).is_empty());
    }

    /// The damaging orb (`1E61.003`, graph `1100`): `02D5` (50 a second)
    /// on the enemy within 4 m, a pool of 200 (four 50s), `STU_D3F71FCF`
    /// st3.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_damaging_orb_hurts_the_enemy_near_it_until_its_pool_is_spent() {
        orb_spends_its_pool(Orb {
            definition: 0x0400_0000_0000_1e61,
            graph: 0x1100,
            team: 2,
            aura: 0x04a0_0000_0000_02d5,
            rate: Value::Integer(50),
            heal: false,
            pool: 4,
            slow: 3,
        });
    }

    /// The healing orb (`1E60.003`, graph `10FF`): `02A1` (65 a second) on
    /// the hurt ally within 5 m, a pool of 300 (six 50s), `STU_D3F71FCF`
    /// st4.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_healing_orb_heals_the_hurt_ally_near_it_until_its_pool_is_spent() {
        orb_spends_its_pool(Orb {
            definition: 0x0400_0000_0000_1e60,
            graph: 0x10ff,
            team: 1,
            aura: 0x04a0_0000_0000_02a1,
            rate: Value::Integer(65),
            heal: true,
            pool: 6,
            slow: 4,
        });
    }
}
