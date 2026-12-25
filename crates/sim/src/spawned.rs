//! Native dynamic entities, running their own authored roots. Body graph
//! creations and projectile-created actors share the same runtime and
//! cleanup; the match supplies native transform/ownership and routes the
//! graphs' outputs, rather than implementing each hero's ability again.

use std::{io, sync::Arc};

use lucy_script::{
    codecs::CodecTable,
    graph::GraphStore,
    mode::EVERY_ENTITY,
    player::EntityChange,
    snapshot::SnapshotEncoder,
    vm::{
        AuraChange, EntityCreation, GameMessage, HealthChange, MapRays, MessageEnd, OwnedEntity,
        PlayRequest, ScopeChange, ScopeSource, Site, TargetCandidate, TrackedStat, Unknowns,
    },
    wire::{Value, Variables},
};

use crate::{
    placed_script::PlacedFrame,
    projectile_flight::{
        ContactDisposition, ContactKind, FlightContact, FlightEvent, ProjectileActorEvent,
        ProjectileImpactCreation,
    },
    projectiles::{FIELD_ENTITY, ProjectileActorKey, ShotKey},
};

mod actor;
pub use actor::Actor;
pub(crate) use actor::{Attachment, native_frame};

/// One physical projectile's canonical identity and immutable birth
/// provenance, independent of which viewer has ACKed its create.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ProjectileActorFlight {
    pub key: ProjectileActorKey,
    pub entity: u32,
    pub definition: u64,
    pub position: [f64; 3],
    /// Its launch direction, which its entity faces.
    pub direction: [f64; 3],
    /// The entity the script instance that shot it was created with.
    pub creator: u32,
    pub hero: u64,
    pub owner: u32,
    pub team: i64,
}

fn frame_encoder<'a>(
    graphs: &'a GraphStore,
    codecs: &'a CodecTable,
    unknowns: Unknowns,
) -> SnapshotEncoder<'a> {
    SnapshotEncoder::new(graphs, codecs).with_unknowns(unknowns)
}

/// The game message of a projectile that hit something.
const HIT: u64 = 0x0240_0000_0000_05d4;
/// The game message of a projectile whose flight ended.
const ENDED: u64 = 0x0240_0000_0000_059d;

/// [`HIT`]'s parameters: the struck entity, none for the map, whose surface
/// normal comes with it.
fn contact_parameters(contact: &FlightContact) -> Variables {
    match contact.kind {
        ContactKind::Body { entity, .. } => Variables::from([(0x03e3, Value::Entity(entity))]),
        ContactKind::Map { normal, .. } => {
            Variables::from([(0x03e3, Value::Null), (0x0411, Value::Vector(normal))])
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ActorOrigin {
    Created,
    Field(ShotKey),
    Projectile(ProjectileActorKey),
}

struct Spawned {
    origin: ActorOrigin,
    actor: Actor,
    /// Contact handed a scripted actor's lifetime to its own graph.
    contact_lifetime: bool,
    contact_dirty: bool,
}

/// One match's native actor registry. Candidate data is shared by moving
/// one vector through the worlds, not copied once per actor.
pub struct SpawnedEntities {
    graphs: Arc<GraphStore>,
    codecs: CodecTable,
    geometry: Arc<crate::spawn_geometry::SpawnGeometry>,
    mode: u64,
    ruleset: u64,
    mode_random: f32,
    /// How the actors' scripts treat unknown content, as their creators'.
    unknowns: Unknowns,
    /// The room frame of the last advance or start: message handlers
    /// settle their outputs at it.
    frame: u32,
    map_rays: Option<Arc<dyn MapRays>>,
    candidates: Vec<TargetCandidate>,
    spawned: Vec<Spawned>,
    retired: Vec<ProjectileActorKey>,
    ended: Vec<ShotKey>,
    ended_flights: Vec<ProjectileActorKey>,
    projectile_births: Vec<(ProjectileActorKey, u32)>,
    auras: Vec<AuraChange>,
    messages: Vec<GameMessage>,
    message_ends: Vec<MessageEnd>,
    stats: Vec<TrackedStat>,
    health_changes: Vec<HealthChange>,
    plays: Vec<PlayRequest>,
    /// The scope instances the actors' graphs open or close on other
    /// entities ([`Self::take_scope_changes`]).
    scopes: Vec<ScopeChange>,
    foreign_variables: Arc<[(u32, lucy_script::wire::Variables)]>,
    health_updates: Vec<lucy_wire::entity::EntityUpdate>,
}

impl SpawnedEntities {
    pub fn new(
        graphs: Arc<GraphStore>,
        geometry: Arc<crate::spawn_geometry::SpawnGeometry>,
        mode: u64,
        ruleset: u64,
        mode_random: f32,
        map_rays: Option<Arc<dyn MapRays>>,
    ) -> Self {
        Self {
            graphs,
            codecs: CodecTable::client(),
            geometry,
            mode,
            ruleset,
            mode_random,
            unknowns: Unknowns::for_build(),
            frame: 0,
            map_rays,
            candidates: Vec::new(),
            spawned: Vec::new(),
            retired: Vec::new(),
            ended: Vec::new(),
            ended_flights: Vec::new(),
            auras: Vec::new(),
            projectile_births: Vec::new(),
            messages: Vec::new(),
            message_ends: Vec::new(),
            stats: Vec::new(),
            health_changes: Vec::new(),
            plays: Vec::new(),
            scopes: Vec::new(),
            foreign_variables: Arc::from([]),
            health_updates: Vec::new(),
        }
    }

    pub fn with_unknowns(mut self, unknowns: Unknowns) -> Self {
        self.unknowns = unknowns;
        self
    }

    /// The bodies the match has now, for the actors made before the next
    /// [`Self::advance`]: an actor's graphs read their creator's body and
    /// controller in its birth frame.
    pub(crate) fn set_candidates(&mut self, candidates: Vec<TargetCandidate>) {
        self.candidates = candidates;
    }

    /// What a player's hero left behind goes when he changes hero or leaves
    /// the match: every entity of his (`controller`) that his bodies of
    /// `hero` made, or of any hero when he leaves (`None`), the landed
    /// devices, pets and flights alike, the way a graph's own removal goes
    /// (`STU_523EE38D` → [`EntityChange::Destroy`]): no death, no credit.
    /// Assumption, the retail server's native rule: no graph of the devices
    /// or of their owners removes them when the owner's body goes
    /// (`refs/reports/Deployables.md` "What removes a landed entity when its
    /// owner's body goes"); the user saw the Steel Trap go on a hero swap
    /// (2026-12-23), and Torbjörn's turret went on a switch, not on his
    /// death. A death, a respawn as the same hero, a revival or a body a
    /// graph makes (D.Va's mech, Echo's Duplicate) removes nothing.
    pub fn remove_left_behind(&mut self, tick: u32, controller: u32, hero: Option<u64>) {
        let gone: Vec<EntityChange> = self
            .spawned
            .iter()
            .filter(|item| {
                item.actor.world.controller == controller
                    && hero.is_none_or(|hero| item.actor.world.hero == hero)
            })
            .map(|item| EntityChange::Destroy(item.actor.entity))
            .collect();
        if !gone.is_empty() {
            tracing::debug!(
                target: "lucy::script",
                tick,
                controller = format_args!("{controller:08X}"),
                hero = format_args!("{:016X}", hero.unwrap_or(0)),
                ?gone,
                "left behind: removed"
            );
            self.change_entities(tick, gone);
        }
    }

    pub fn owned_by(&self, body: u32) -> Vec<OwnedEntity> {
        self.spawned
            .iter()
            .filter(|item| item.actor.source.entity == body)
            .map(|item| OwnedEntity {
                entity: item.actor.entity,
                projectile: matches!(item.origin, ActorOrigin::Projectile(_)),
                position: item.actor.world.position,
                health: Some(item.actor.world.vitals.health_snapshot()),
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
            let previous = actor.world.install_foreign_snapshot(variables);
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
            .position(|item| item.actor.entity == entity && item.origin == ActorOrigin::Created)?;
        Some(self.spawned.remove(index).actor)
    }

    /// Apply native damage (the caller's: with its death, held at an
    /// Unkillable floor, or none while an Invincible state holds it), then
    /// deliver the ordinary graph damage/contact/death messages on this
    /// exact component (`0011.025` when its pools took some, `00C8.025`
    /// with `taken`, what the hit brought, always: as a body takes them,
    /// [`crate::combat::hit_messages`]). What its graph removes or makes
    /// in answer (`0096` rid0 removes a dead barrier) happens at once, so
    /// no later shot of the tick meets a retired actor.
    #[allow(clippy::too_many_arguments)]
    pub fn damage_actor(
        &mut self,
        entity: u32,
        source: lucy_script::vitals::Death,
        taken: f64,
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
        let hurt = damage.dealt > 0.0;
        tracing::debug!(
            target: "lucy::hits",
            "actor {entity:08X} took {:.3} of {taken:.3} from {:08X}, {:.3} left{}",
            damage.dealt,
            source.killer,
            actor.world.vitals.total(),
            if damage.killed { ", killed" } else { "" }
        );
        let (message, mut parameters) =
            crate::combat::damage_message(source.killer, damage.dealt, tags, direction);
        let contact = crate::combat::contact_message(source.killer, taken, tags, direction);
        let death = damage
            .killed
            .then(|| crate::combat::death_message(source.killer, false, loadout, tags, &[], None));
        if let Some((_, death)) = &death {
            parameters.extend(death.clone());
        }
        let result = actor.run(&mut self.candidates, |component, world| {
            if !hurt {
                let (contact, parameters) = contact;
                component.receive_message(source.killer, contact, parameters, world)?;
                return Ok(());
            }
            for (id, value) in world.vitals.health_variables() {
                component.set_entity_variable(id, lucy_script::wire::Value::Float(value), world)?;
            }
            component.set_entity_variable(
                478,
                lucy_script::wire::Value::Bool(world.vitals.death().is_some()),
                world,
            )?;
            component.receive_message(source.killer, message, parameters, world)?;
            let (contact, parameters) = contact;
            component.receive_message(source.killer, contact, parameters, world)?;
            if let Some((message, parameters)) = death {
                component.receive_message(source.killer, message, parameters, world)?;
            }
            Ok(())
        });
        if let Err(error) = result {
            eprintln!("spawned actor {entity:08X} damage message failed: {error}");
        }
        self.settle(self.frame);
        Some(damage)
    }

    pub(crate) fn replicated_actors(&self) -> impl Iterator<Item = &Actor> {
        self.spawned
            .iter()
            .filter(|item| item.origin == ActorOrigin::Created)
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
            entity,
            source,
            creation,
            hero,
            team,
            owner,
            tick,
            ActorOrigin::Created,
            None,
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
                        entity,
                        source,
                        creation,
                        hero,
                        team,
                        owner,
                        tick,
                        ActorOrigin::Created,
                        None,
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
        origin: ActorOrigin,
        shot_creator: Option<u32>,
    ) -> bool {
        self.frame = tick;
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
            self.unknowns,
            self.map_rays.clone(),
            &self.foreign_variables,
            filter_bits,
            shot_creator,
            &mut self.candidates,
        ) {
            Ok(actor) => {
                self.spawned.push(Spawned {
                    origin,
                    actor,
                    contact_lifetime: false,
                    contact_dirty: false,
                });
                if let ActorOrigin::Projectile(key) = origin {
                    self.projectile_births.push((key, entity));
                }
                true
            }
            Err(error) => {
                eprintln!(
                    "spawned entity {entity:08X} of {:08X} did not start: {error}",
                    source.entity
                );
                if let ActorOrigin::Projectile(key) = origin {
                    self.retired.push(key);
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
        flights: &[ProjectileActorFlight],
    ) {
        self.frame = tick;
        self.candidates = candidates;
        let mut index = 0;
        while index < self.spawned.len() {
            let item = &mut self.spawned[index];
            if let ActorOrigin::Projectile(key) = item.origin {
                if let Some(flight) = flights.iter().find(|flight| flight.key == key) {
                    item.actor.world.position = flight.position;
                } else if !item.contact_lifetime {
                    self.remove(index);
                    continue;
                }
            }
            let result = item.actor.advance_frame(tick, &mut self.candidates);
            if let Err(error) = result {
                eprintln!("spawned actor {:08X} stopped: {error}", item.actor.entity);
                self.remove(index);
            } else {
                index += 1;
            }
        }
        self.retired
            .retain(|key| flights.iter().any(|flight| flight.key == *key));
        for (shot, entity, position) in opened {
            self.start_field(shot, entity, position, tick);
        }
        for flight in flights {
            let origin = ActorOrigin::Projectile(flight.key);
            // Canonical physical existence does not require an initial graph:
            // the production spawn index omits empty-root definitions.
            if self.spawned.iter().any(|item| item.origin == origin)
                || self.retired.contains(&flight.key)
            {
                continue;
            }
            let source = Site {
                entity: flight.key.shot.0.entity,
                instance: 0,
                graph: 0,
                node: None,
            };
            self.start(
                flight.entity,
                source,
                EntityCreation {
                    definition: flight.definition,
                    position: Some(flight.position),
                    forward: Some(flight.direction),
                    up: Some(
                        crate::path_follower::launch_up(flight.direction.map(|part| part as f32))
                            .map(f64::from),
                    ),
                    ..EntityCreation::default()
                },
                flight.hero,
                flight.team,
                flight.owner,
                tick,
                origin,
                Some(flight.creator),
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
        let encoder = frame_encoder(&self.graphs, &self.codecs, self.unknowns);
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
    fn start_field(&mut self, shot: ShotKey, entity: u32, position: [f64; 3], tick: u32) {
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
                definition: FIELD_ENTITY,
                position: Some(position),
                ..EntityCreation::default()
            },
            0,
            team,
            owner,
            tick,
            ActorOrigin::Field(shot),
            None,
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
        self.scopes.extend(actor.world.take_scope_changes());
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
        match item.origin {
            ActorOrigin::Created => {}
            ActorOrigin::Projectile(key) => {
                self.retired.push(key);
                self.ended_flights.push(key);
            }
            ActorOrigin::Field(shot) => self.ended.push(shot),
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
                self.scopes.extend(item.actor.world.take_scope_changes());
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
            if matches!(item.origin, ActorOrigin::Field(shot) if !live.contains(&shot)) {
                self.remove(index);
            } else {
                index += 1;
            }
        }
    }

    pub(crate) fn take_ended(&mut self) -> Vec<ShotKey> {
        std::mem::take(&mut self.ended)
    }
    pub(crate) fn take_ended_flights(&mut self) -> Vec<ProjectileActorKey> {
        std::mem::take(&mut self.ended_flights)
    }
    /// Successful physical births, once each, even if already retired.
    pub fn take_projectile_births(
        &mut self,
    ) -> impl Iterator<Item = (ProjectileActorKey, u32)> + '_ {
        self.projectile_births.drain(..)
    }
    pub fn take_auras(&mut self) -> Vec<AuraChange> {
        std::mem::take(&mut self.auras)
    }
    pub fn take_messages(&mut self) -> (Vec<GameMessage>, Vec<MessageEnd>) {
        for message in &self.messages {
            tracing::debug!(
                target: "lucy::hits",
                "actor message {:016X} from {:08X} to {:08X}",
                message.message,
                message.sender,
                message.target
            );
        }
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

    /// The scope instances the actors' scope states opened or closed on
    /// other entities since the last call, for the match to open or close
    /// in the target's scripts: the Immortality Field's `1762` pos14
    /// (`STU_CB4905E9`) plays `1763` (its health floor, `STU_61FE0F01`) on
    /// every body its search lists. A removed actor's closes come too.
    pub fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        for item in &mut self.spawned {
            self.scopes.extend(item.actor.world.take_scope_changes());
        }
        std::mem::take(&mut self.scopes)
    }

    /// The instance a scope change opened on its target, back to the
    /// actor's scope state that asked for it.
    pub fn scope_opened(&mut self, source: ScopeSource, target: u32, instance: u16) {
        if let Some(item) = self
            .spawned
            .iter_mut()
            .find(|item| item.actor.entity == source.entity)
        {
            item.actor.component.scope_opened(source, target, instance);
        }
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

    /// The projectile messages its flight's events send an actor's graph:
    /// `05D4` when it hit something and ended or stuck there, with the struck
    /// entity and the surface; `059D` once when its flight ended, however
    /// it did: by a contact, by its range or lifetime, or by the end of
    /// an attachment (`refs/reports/ProjectilePorts.md` "A projectile's end
    /// by range or lifetime"). The client sends neither; that the retail
    /// server sent `059D` at its common end is an inference, which the
    /// graphs bear out: a sentry (`157F`) and Echo's bomb (`22B8`) remove
    /// themselves at a `059D` that no `05D4` came before.
    /// A flight that went with its owner's body has no end and sends
    /// nothing. The contact that takes its flight's landing recipe
    /// ([`crate::projectile_flight::ProjectileFlight::take_impact_spawn`])
    /// also creates that entity, whether or not the flight's own actor has
    /// a graph ([`Self::spawn_impact`]).
    pub(crate) fn receive_projectile_events(
        &mut self,
        tick: u32,
        events: impl IntoIterator<Item = ProjectileActorEvent>,
    ) {
        let mut changed = false;
        for ProjectileActorEvent {
            key,
            entity,
            event,
            impact_spawn,
        } in events
        {
            let (message, parameters, position) = match event {
                FlightEvent::Contact(contact)
                    if matches!(
                        contact.disposition,
                        ContactDisposition::End | ContactDisposition::Stick
                    ) =>
                {
                    (HIT, contact_parameters(&contact), contact.centre)
                }
                FlightEvent::Contact(_) => continue,
                FlightEvent::End(point) => (ENDED, Variables::new(), point),
            };
            changed |= self.projectile_message(key, entity, message, parameters, position);
            if let Some(impact) = impact_spawn {
                changed |= self.spawn_impact(tick, impact, position).is_some();
            }
        }
        if !changed {
            return;
        }
        self.settle(tick);
        for item in self.spawned.iter_mut().filter(|item| item.contact_dirty) {
            match item.actor.refresh_health(&mut self.candidates) {
                Ok(Some(update)) => self.health_updates.push(update),
                Ok(None) => {}
                Err(error) => eprintln!(
                    "spawned actor {:08X} contact health update failed: {error}",
                    item.actor.entity,
                ),
            }
        }
        self.settle(tick);
        let encoder = frame_encoder(&self.graphs, &self.codecs, self.unknowns);
        for item in &mut self.spawned {
            if std::mem::take(&mut item.contact_dirty)
                && let Err(error) = item.actor.project(&encoder)
            {
                eprintln!(
                    "spawned actor {:08X} contact cannot project: {error}",
                    item.actor.entity
                );
            }
        }
    }

    /// A projectile message to its flight's actor; false when the actor
    /// is gone or has no graph to own a new lifetime.
    fn projectile_message(
        &mut self,
        key: ProjectileActorKey,
        entity: u32,
        message: u64,
        parameters: Variables,
        position: [f64; 3],
    ) -> bool {
        let Some(item) = self.spawned.iter_mut().find(|item| {
            item.origin == ActorOrigin::Projectile(key) && item.actor.entity == entity
        }) else {
            return false;
        };
        if !item
            .actor
            .component
            .snapshot()
            .is_some_and(|snapshot| !snapshot.instances.is_empty())
        {
            return false;
        }
        item.actor.world.position = position;
        let sender = item.actor.source.entity;
        let mut taken = false;
        if let Err(error) = item.actor.run(&mut self.candidates, |component, world| {
            taken = component.receive_message(sender, message, parameters, world)? != 0;
            Ok(())
        }) {
            eprintln!("spawned actor {entity:08X} projectile message failed: {error}");
        }
        // A landed actor lives on until its graph removes it, and so does
        // one whose graph takes the end. Another goes with its flight.
        item.contact_lifetime |= taken || message == HIT;
        item.contact_dirty = true;
        true
    }

    /// The entity a flight leaves where it lands (`STU_78BF9026`): a new
    /// actor of its definition at the contact's centre, through the
    /// allocator, roots and replication of a graph's creation node, with
    /// its shooter as he was when he fired; then the graph the recipe
    /// names, with its overrides. Its 20 other options are kept on the
    /// creation, not applied (`refs/reports/Deployables.md`
    /// "Impact-spawn migration").
    fn spawn_impact(
        &mut self,
        tick: u32,
        impact: ProjectileImpactCreation,
        position: [f64; 3],
    ) -> Option<u32> {
        let lucy_script::weapons::ProjectileImpactSpawn {
            source,
            definition,
            graph,
            variables,
            native_fields,
        } = Arc::unwrap_or_clone(impact.recipe);
        if native_fields.values().any(|value| *value != Value::Null) {
            tracing::debug!(
                target: "lucy::script",
                graph = source.graph,
                node = ?source.node,
                ?native_fields,
                "STU_78BF9026 options kept without a meaning",
            );
        }
        let entity = self.spawn_contact(
            tick,
            source,
            EntityCreation {
                definition,
                position: Some(position),
                native_fields,
                ..EntityCreation::default()
            },
            impact.hero,
            impact.team,
            impact.owner,
        )?;
        if let Some(graph) = graph {
            self.play_script(
                &PlayRequest {
                    target: entity,
                    graph,
                    variables,
                    creator: source.entity,
                    parameters: Vec::new(),
                    policy: 0,
                    caller: source.entity,
                    site: source,
                },
                tick,
            );
        }
        if let Some(item) = self
            .spawned
            .iter_mut()
            .find(|item| item.actor.entity == entity)
        {
            item.contact_dirty = true;
        }
        Some(entity)
    }

    pub fn receive_message(&mut self, message: &GameMessage) {
        for item in &mut self.spawned {
            if message.target == item.actor.entity || message.target == EVERY_ENTITY {
                if message.target != EVERY_ENTITY {
                    tracing::debug!(
                        target: "lucy::hits",
                        "actor {:08X} received {:016X} from {:08X}",
                        item.actor.entity,
                        message.message,
                        message.sender
                    );
                }
                if let Err(error) = item.actor.receive(&mut self.candidates, message) {
                    eprintln!(
                        "spawned actor {:08X} message failed: {error}",
                        item.actor.entity
                    );
                }
            }
        }
        // Message entries run now, as in MapEntityWorld. Publish their
        // outputs and removals before the room drains auras/messages;
        // waiting for advance would leave a spent source live one tick.
        self.settle(self.frame);
    }

    /// Whether `end.sender`, one of these, holds the message to the target
    /// now ([`lucy_script::vm::Component::held_sends`]).
    pub fn holds_send(&self, end: &MessageEnd) -> bool {
        self.actors()
            .any(|actor| actor.entity == end.sender && actor.component.held_sends().contains(end))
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
        self.settle(self.frame);
    }

    /// The encoder of the actors' frames.
    pub(crate) fn encoder(&self) -> SnapshotEncoder<'_> {
        frame_encoder(&self.graphs, &self.codecs, self.unknowns)
    }

    pub(crate) fn frame(&self, shot: ShotKey) -> Option<&PlacedFrame> {
        self.spawned
            .iter()
            .find(|item| item.origin == ActorOrigin::Field(shot))?
            .actor
            .frame()
    }
    pub(crate) fn flight_frames(&self) -> impl Iterator<Item = (ProjectileActorKey, &PlacedFrame)> {
        self.spawned.iter().filter_map(|item| match item.origin {
            ActorOrigin::Projectile(key) => Some((key, item.actor.frame()?)),
            _ => None,
        })
    }
    pub(crate) fn flight_speeds(&self) -> impl Iterator<Item = (ProjectileActorKey, f64)> + '_ {
        self.spawned.iter().filter_map(|item| match item.origin {
            ActorOrigin::Projectile(key) => Some((key, item.actor.world.projectile_speed)),
            _ => None,
        })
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
            possession: lucy_script::expr::BodyPossession::same(Some(entity)),
            published_hero: None,
            entity,
            velocity: None,
            team: Some(team),
            dead: false,
            filter: crate::scene::body_filter(
                lucy_script::vm::BodyRole::Hero,
                0x80_0000 << team,
                false,
            ),
            controller: Some(entity & !0xff),
            player: Some(entity & !0xff),
            ai: false,
            ai_control: None,
            feet,
            eye_position: None,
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

    /// Moira's Fade leaves entity `1ED3` behind to say its line, whose graph
    /// `1154` waits 0.1 s, says stimulus `08D6` (rid1, line `A2A6`, 581 ms),
    /// waits 1 s after the line and removes the entity (rid3): at 1681 ms,
    /// in frame 105.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn fades_voice_entity_goes_a_second_after_its_line() {
        const MOIRA: u32 = 0xa000_0101;
        const FADE: u32 = 0x8f00_0043;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let mut candidates = vec![body(MOIRA, 0, [0.0; 3])];
        let mut actor = Actor::start(
            graphs,
            FADE,
            Site {
                entity: MOIRA,
                instance: 1,
                graph: 0x0f7c,
                node: None,
            },
            EntityCreation {
                definition: 0x0400_0000_0000_1ed3,
                position: Some([0.0; 3]),
                ..EntityCreation::default()
            },
            0,
            0,
            MOIRA & !0xff,
            0,
            0,
            0,
            0.0,
            Unknowns::for_build(),
            None,
            &Arc::from([]),
            0,
            None,
            &mut candidates,
        )
        .unwrap();
        let gone = (1..1000).find(|&frame| {
            actor.advance_frame(frame, &mut candidates).unwrap();
            actor
                .world
                .take_entity_changes()
                .contains(&EntityChange::Destroy(FADE))
        });
        assert_eq!(gone, Some(105));
    }

    /// An attached actor (`STU_72DDE005`) stands where its parent takes it,
    /// whatever its definition. Its create gives the client a movement state
    /// only for an entity with component 28: with one for another entity the
    /// client leaves the match (Moira's Fade, `1ED3`).
    #[test]
    fn an_attached_actor_follows_its_parent_with_or_without_a_movement_state() {
        use lucy_wire::entity::MovementParent;
        const PARENT: u32 = 0xa000_0101;
        const ATTACH: u64 = 0x0240_0000_0000_0003;
        for movement in [true, false] {
            let graphs = GraphStore::from_json(
                &serde_json::to_vec(&serde_json::json!({
                    "version": 1, "bodies": {}, "missing": [],
                    "entities": { "0x0400000000001234": {
                        "hero": null, "name": "attached", "manager": null, "weapons": [],
                        "graphs": [{"graph": 42, "m_1EB5A024": null, "m_75408640": 0}],
                        "movement": movement, "target_tags": []
                    }},
                    "graphs": [{
                        "index": 42, "items": 2, "states": [0], "entries": [1], "remote": [],
                        "sync_vars": [], "containers": {}, "unknown_nodes": [], "fields": {},
                        "header": {"m_nodesBitCount": 1, "m_statesBitCount": 1,
                            "m_remoteSyncNodesBitCount": 1, "m_syncVarsBitCount": 1},
                        "nodes": [
                            {"pos": 0, "class": "STU_72DDE005", "uid": 0, "rid": 0,
                             "remote": -1, "state": 0, "client_only": false,
                             "server_only": false, "fields": {
                                "m_2BBEEAB8": true, "m_ADEB6E05": false,
                                "m_3E3E203A": {"$": "STUConfigVarDynamic",
                                    "m_identifier": 10, "m_60DB8F99": 1},
                                "m_4B679A9F": {"$": "STUConfigVarVec3",
                                    "m_value": {"X": 0.5, "Y": 1.0, "Z": 2.0}}}},
                            {"pos": 1, "class": "STUStatescriptEntryGameMessage", "uid": 1,
                             "rid": 1, "remote": -1, "state": null, "client_only": false,
                             "server_only": false, "fields": {
                                "m_gameMessage": {"m_gameMessage": "0x0240000000000003"},
                                "m_outPlug": {"$": "Plug", "links": [[0, "m_beginPlug"]]}}}
                        ]
                    }]
                }))
                .unwrap(),
            )
            .unwrap();
            let mut candidates = vec![body(PARENT, 0, [10.0, 0.0, 0.0])];
            let mut actor = Actor::start(
                Arc::new(graphs),
                0x8f00_0042,
                Site {
                    entity: PARENT,
                    instance: 1,
                    graph: 1,
                    node: None,
                },
                EntityCreation {
                    definition: 0x0400_0000_0000_1234,
                    position: Some([1.0, 2.0, 3.0]),
                    ..EntityCreation::default()
                },
                0,
                0,
                PARENT & !0xff,
                0,
                0,
                42,
                0.0,
                Unknowns::Refuse,
                None,
                &Arc::from([]),
                0,
                None,
                &mut candidates,
            )
            .unwrap();
            assert_eq!(actor.create.movement.is_some(), movement);
            assert_eq!(actor.create.position, [1.0, 2.0, 3.0]);
            actor
                .run(&mut candidates, |component, world| {
                    component.set_entity_variable(10, Value::Entity(PARENT), world)?;
                    component.receive_message(0, ATTACH, Variables::new(), world)?;
                    Ok(())
                })
                .unwrap();
            for (frame, x) in [(43, 10.0), (44, 20.0)] {
                candidates[0].feet = [x, 0.0, 0.0];
                actor.advance_frame(frame, &mut candidates).unwrap();
                assert_eq!(actor.world.position, [x + 0.5, 1.0, 2.0]);
                assert_eq!(actor.model_frame().translation, actor.world.position);
                assert_eq!(actor.create.position, [x as f32 + 0.5, 1.0, 2.0]);
                let sent = actor
                    .create
                    .movement
                    .map(|sent| (sent.parent, sent.position));
                let local = MovementParent {
                    entity: PARENT,
                    node: 0,
                };
                assert_eq!(
                    sent,
                    movement.then_some((Some(local), [0.5, 1.0, 2.0])),
                    "frame {frame}"
                );
            }
        }
    }

    fn installed_graphs() -> Arc<GraphStore> {
        let data = lucy_testkit::runtime_dir().join("data");
        Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap())
    }

    fn contact_actor(definition: u64) -> (SpawnedEntities, ProjectileActorFlight) {
        contact_actor_in(definition, installed_graphs())
    }

    fn contact_actor_in(
        definition: u64,
        graphs: Arc<GraphStore>,
    ) -> (SpawnedEntities, ProjectileActorFlight) {
        const SOURCE: u32 = 0xa000_0101;
        let mut spawned = SpawnedEntities::new(graphs, Arc::default(), 0, 0, 0.0, None);
        let foreign: Arc<[(u32, Variables)]> =
            Arc::from([(SOURCE, Variables::from([(253, Value::Float(200.0))]))]);
        spawned.set_foreign_variables(&foreign);
        let flight = ProjectileActorFlight {
            key: ProjectileActorKey {
                shot: (
                    BodyId {
                        entity: SOURCE,
                        generation: 1,
                    },
                    ProjectileToken::server(1),
                ),
                index: 0,
            },
            entity: 0x8001_0000,
            definition,
            position: [1.0, 2.0, 3.0],
            direction: [0.0, 0.0, 1.0],
            creator: 0xa000_0101,
            hero: 0,
            owner: 0xa000_0100,
            team: 0,
        };
        spawned.advance(0, vec![body(SOURCE, 0, [0.0; 3])], [], &[flight]);
        assert_eq!(spawned.entities(), [flight.entity]);
        (spawned, flight)
    }

    /// Hanzo's dragon flies along `#634`, which `0BA6` rid10 reads from the
    /// facing of the Dragonstrike arrow `034F` at its end: the direction it
    /// was shot in, with its heading (`#501`) and pitch (`#502`) beside it.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_dragon_takes_the_direction_its_arrow_was_shot_in() {
        let graphs = installed_graphs();
        for [yaw, pitch] in [
            [0.0, 0.0],
            [90.0, 0.0],
            [-135.0, 25.0],
            [40.0, -60.0],
            [180.0, 0.0],
            [0.0, 90.0],
        ] {
            let (yaw_sin, yaw_cos) = f64::to_radians(yaw).sin_cos();
            let (pitch_sin, pitch_cos) = f64::to_radians(pitch).sin_cos();
            let direction = [yaw_sin * pitch_cos, -pitch_sin, yaw_cos * pitch_cos];
            let (_, arrow) = contact_actor_in(0x0400_0000_0000_034f, Arc::clone(&graphs));
            let arrow = ProjectileActorFlight { direction, ..arrow };
            let mut spawned =
                SpawnedEntities::new(Arc::clone(&graphs), Arc::default(), 0, 0, 0.0, None);
            spawned.advance(0, vec![body(0xa000_0101, 0, [0.0; 3])], [], &[arrow]);
            spawned.receive_projectile_events(0, [flight_end(arrow, [1.0, 2.0, 13.0])]);
            let snapshot = spawned
                .actors()
                .next()
                .unwrap()
                .component
                .snapshot()
                .unwrap();
            let instance = snapshot
                .instances
                .values()
                .find(|instance| instance.graph == 0x0ba6)
                .unwrap();
            let Value::Vector(taken) = &instance.variables[&634] else {
                panic!("no direction for {yaw} {pitch}")
            };
            // Straight down is the loosest: the arcsine of an f32 next to 1.
            for (taken, wanted) in taken.iter().zip(direction) {
                assert!((taken - wanted).abs() < 5e-4, "{yaw} {pitch}: {taken}");
            }
            // The turn, not its number: 180 and -180 are one heading.
            let angle = |id, wanted: f64| {
                let Value::Float(taken) = instance.variables[&id] else {
                    panic!("no angle #{id} for {yaw} {pitch}")
                };
                let off = (taken - wanted + 180.0).rem_euclid(360.0) - 180.0;
                assert!(off.abs() < 0.02, "#{id} for {yaw} {pitch}: {taken}");
            };
            angle(501, yaw);
            angle(502, -pitch);
        }
    }

    /// The dragon's aura `0118` hurts for the body `#21709` possesses, which
    /// `0BA6` rid17 and rid19 set to the controller of the arrow's
    /// `STU_2B2E2F6D` kind 2: not its shooter (kind 0) but the creator of the
    /// script that shot it, here another body.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_dragon_hurts_for_the_controller_of_its_shots_creator() {
        let bodies = || {
            [0xa000_0101, 0xa000_0201]
                .map(|entity| body(entity, 0, [0.0; 3]))
                .to_vec()
        };
        let graphs = installed_graphs();
        let (_, arrow) = contact_actor_in(0x0400_0000_0000_034f, Arc::clone(&graphs));
        let arrow = ProjectileActorFlight {
            creator: 0xa000_0201,
            ..arrow
        };
        let mut spawned = SpawnedEntities::new(graphs, Arc::default(), 0, 0, 0.0, None);
        spawned.advance(0, bodies(), [], &[arrow]);
        spawned.receive_projectile_events(0, [flight_end(arrow, [1.0, 2.0, 13.0])]);
        for tick in 1..=8 {
            spawned.advance(tick, bodies(), [], &[]);
            for request in spawned.take_play_requests() {
                spawned.play_script(&request, tick);
            }
        }
        let flight = spawned
            .actors()
            .flat_map(|actor| actor.component.snapshot().unwrap().instances.values())
            .find(|instance| instance.graph == 0x0132)
            .unwrap();
        assert_eq!(flight.variables[&21709], Value::Entity(0xa000_0200));
    }

    fn flight_end(flight: ProjectileActorFlight, point: [f64; 3]) -> ProjectileActorEvent {
        ProjectileActorEvent {
            key: flight.key,
            entity: flight.entity,
            event: FlightEvent::End(point),
            impact_spawn: None,
        }
    }

    /// A contact that ends the flight, and that end.
    fn terminal_contact(
        flight: ProjectileActorFlight,
        kind: ContactKind,
    ) -> [ProjectileActorEvent; 2] {
        let end = flight_end(flight, flight.position);
        let contact = ProjectileActorEvent {
            event: FlightEvent::Contact(FlightContact {
                frame: 0,
                centre: flight.position,
                kind,
                disposition: ContactDisposition::End,
            }),
            ..end.clone()
        };
        [contact, end]
    }

    const FLOOR: ContactKind = ContactKind::Map {
        witness: [1.0, 1.9, 3.0],
        normal: [0.0, 1.0, 0.0],
        entity: 0,
        node: 0,
    };

    /// Each hero volley's `m_49CBA3BC` names an entity other than its
    /// flight's, and the contact that takes it creates that entity where the
    /// flight landed, for its shooter, with the graph it names running:
    /// Orisa's barrier and Supercharger, the Steel Trap, the Immortality
    /// Field's lamp, Torbjörn's turret.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn installed_landing_recipes_create_their_own_entities_and_graphs() {
        use lucy_script::{
            expr::{EmptyContext, evaluate},
            weapons::ProjectileImpactSpawn,
        };
        let graphs = installed_graphs();
        for (graph, rid, flight_id, landed_id, explicit) in [
            (0x0bd7, 1, 0x1846_u64, 0x14a1_u64, Some(0x0bd8)),
            (0x0cf5, 22, 0x1ccb, 0x174e, None),
            (0x09ba, 5, 0x11a9, 0x103a, Some(0x09bb)),
            (0x1761, 19, 0x29a8, 0x29a9, Some(0x1762)),
            (0x16c5, 3, 0x2931, 0x28b7, None),
        ] {
            let (mut spawned, flight) =
                contact_actor_in(0x0400_0000_0000_0000 | flight_id, Arc::clone(&graphs));
            let node = graphs.graph(graph).unwrap().by_rid(rid).unwrap();
            let source = Site {
                entity: flight.key.shot.0.entity,
                instance: 1,
                graph,
                node: Some(node.pos),
            };
            let mut context = EmptyContext;
            let recipe = ProjectileImpactSpawn::from_authored(
                node.field("m_49CBA3BC").unwrap(),
                source,
                |field| evaluate(field, &mut context),
            )
            .unwrap()
            .unwrap();
            assert_eq!(recipe.definition, 0x0400_0000_0000_0000 | landed_id);
            assert_eq!(recipe.graph, explicit);
            let native_fields = recipe.native_fields.clone();
            let [mut contact, end] = terminal_contact(flight, FLOOR);
            contact.impact_spawn = Some(ProjectileImpactCreation {
                recipe: Arc::new(recipe),
                hero: flight.hero,
                team: flight.team,
                owner: flight.owner,
            });
            spawned.receive_projectile_events(0, [contact, end]);
            let landed: Vec<_> = spawned
                .replicated_actors()
                .filter(|actor| actor.creation.definition == 0x0400_0000_0000_0000 | landed_id)
                .collect();
            let [landed] = landed.as_slice() else {
                panic!("{graph:04X}: one landed entity, not {}", landed.len());
            };
            assert_ne!(landed.entity, flight.entity);
            assert_eq!(landed.source, source);
            assert_eq!(landed.creation.position, Some(flight.position));
            assert_eq!(landed.creation.native_fields, native_fields);
            assert_eq!(landed.world.controller, flight.owner);
            if let Some(explicit) = explicit {
                assert!(
                    landed
                        .component
                        .snapshot()
                        .unwrap()
                        .instances
                        .values()
                        .any(|instance| instance.graph == explicit),
                    "{graph:04X}"
                );
            }
        }
    }

    /// A hero change takes what that hero of the player left behind, as a
    /// graph's removal goes; leaving takes all of his. Junkrat's Steel Trap
    /// (`09BA` rid5 → `103A`) and Torbjörn's turret (`16C5` rid3 → `28B7`)
    /// land for one player, another player's trap beside them: a change
    /// from a hero who left nothing removes nothing, from Junkrat only his
    /// trap, and leaving his turret; the other player's trap stays.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn a_hero_change_takes_what_the_old_hero_left_and_leaving_takes_the_rest() {
        use lucy_script::{
            expr::{EmptyContext, evaluate},
            weapons::ProjectileImpactSpawn,
        };
        const PLAYER: u32 = 0xa000_0100;
        const OTHER: u32 = 0xa000_0200;
        const JUNKRAT: u64 = 0x02e0_0000_0000_0065;
        const TORBJORN: u64 = 0x02e0_0000_0000_0006;
        const BAPTISTE: u64 = 0x02e0_0000_0000_0221;
        let graphs = installed_graphs();
        let mut spawned =
            SpawnedEntities::new(Arc::clone(&graphs), Arc::default(), 0, 0, 0.0, None);
        let mut land = |token: u32, (graph, rid, flight_id): (u32, u16, u64), hero, owner: u32| {
            let flight = ProjectileActorFlight {
                key: ProjectileActorKey {
                    shot: (
                        BodyId {
                            entity: owner | 1,
                            generation: 1,
                        },
                        ProjectileToken::server(u64::from(token)),
                    ),
                    index: 0,
                },
                entity: 0x8001_0000 | token,
                definition: 0x0400_0000_0000_0000 | flight_id,
                position: [f64::from(token), 0.0, 3.0],
                direction: [0.0, 0.0, 1.0],
                creator: owner | 1,
                hero,
                owner,
                team: 0,
            };
            spawned.advance(token, vec![body(owner | 1, 0, [0.0; 3])], [], &[flight]);
            let node = graphs.graph(graph).unwrap().by_rid(rid).unwrap();
            let source = Site {
                entity: owner | 1,
                instance: 1,
                graph,
                node: Some(node.pos),
            };
            let mut context = EmptyContext;
            let recipe = ProjectileImpactSpawn::from_authored(
                node.field("m_49CBA3BC").unwrap(),
                source,
                |field| evaluate(field, &mut context),
            )
            .unwrap()
            .unwrap();
            let [mut contact, end] = terminal_contact(flight, FLOOR);
            contact.impact_spawn = Some(ProjectileImpactCreation {
                recipe: Arc::new(recipe),
                hero,
                team: 0,
                owner,
            });
            spawned.receive_projectile_events(token, [contact, end]);
        };
        land(1, (0x09ba, 5, 0x11a9), JUNKRAT, PLAYER);
        land(2, (0x16c5, 3, 0x2931), TORBJORN, PLAYER);
        land(3, (0x09ba, 5, 0x11a9), JUNKRAT, OTHER);
        let left = |spawned: &SpawnedEntities| {
            let mut left: Vec<_> = spawned
                .replicated_actors()
                .map(|actor| (actor.world.controller, actor.creation.definition & 0xffff))
                .collect();
            left.sort_unstable();
            left
        };
        assert_eq!(
            left(&spawned),
            [(PLAYER, 0x103a), (PLAYER, 0x28b7), (OTHER, 0x103a)]
        );
        spawned.remove_left_behind(4, PLAYER, Some(BAPTISTE));
        assert_eq!(
            left(&spawned),
            [(PLAYER, 0x103a), (PLAYER, 0x28b7), (OTHER, 0x103a)]
        );
        spawned.remove_left_behind(5, PLAYER, Some(JUNKRAT));
        assert_eq!(left(&spawned), [(PLAYER, 0x28b7), (OTHER, 0x103a)]);
        spawned.remove_left_behind(6, PLAYER, None);
        assert_eq!(left(&spawned), [(OTHER, 0x103a)]);
    }

    /// The Immortality Field's lamp plays its floor graph `1763` on the
    /// body in it (`1762` pos14 `STU_CB4905E9`, a scope change the match
    /// routes), and closes every one it opened when it goes at the end of
    /// its 5 s (`1762` pos16 Wait), or when it is destroyed.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_lamp_opens_its_floor_on_the_body_in_it_and_closes_it_when_it_goes() {
        use lucy_script::{
            expr::{EmptyContext, evaluate},
            weapons::ProjectileImpactSpawn,
        };
        const BAPTISTE: u32 = 0xa000_0101;
        let graphs = installed_graphs();
        let (mut spawned, flight) = contact_actor_in(0x0400_0000_0000_29a8, Arc::clone(&graphs));
        let node = graphs.graph(0x1761).unwrap().by_rid(19).unwrap();
        let source = Site {
            entity: BAPTISTE,
            instance: 1,
            graph: 0x1761,
            node: Some(node.pos),
        };
        let mut context = EmptyContext;
        let recipe = ProjectileImpactSpawn::from_authored(
            node.field("m_49CBA3BC").unwrap(),
            source,
            |field| evaluate(field, &mut context),
        )
        .unwrap()
        .unwrap();
        let [mut contact, end] = terminal_contact(flight, FLOOR);
        contact.impact_spawn = Some(ProjectileImpactCreation {
            recipe: Arc::new(recipe),
            hero: flight.hero,
            team: 1,
            owner: flight.owner,
        });
        spawned.receive_projectile_events(0, [contact, end]);
        let lamp = spawned
            .replicated_actors()
            .find(|actor| actor.creation.definition == 0x0400_0000_0000_29a9)
            .unwrap()
            .entity;
        let mut changes = Vec::new();
        let mut tick = 1;
        while spawned.runs(lamp) && tick < 1000 {
            spawned.advance(tick, vec![body(BAPTISTE, 1, flight.position)], [], &[]);
            for change in spawned.take_scope_changes() {
                // The match opens it on the body and tells the lamp
                // (`game_service::messages` `change_scopes`).
                if let ScopeChange::Open { source, target, .. } = &change {
                    spawned.scope_opened(*source, *target, 7);
                }
                changes.push(change);
            }
            tick += 1;
        }
        // Its 5 s (pos16 Wait), then 0.5 s (pos51 Wait) before pos1 removes
        // it: 5.5 s, the 344th frame of 16 ms.
        assert_eq!(tick - 1, 344);
        assert!(!spawned.runs(lamp));
        let opened: Vec<_> = changes
            .iter()
            .filter_map(|change| match change {
                ScopeChange::Open {
                    source,
                    target: BAPTISTE,
                    graph: 0x1763,
                    played: Some(_),
                    ..
                } => Some(*source),
                _ => None,
            })
            .collect();
        let closed: Vec<_> = changes
            .iter()
            .filter_map(|change| match change {
                ScopeChange::Close {
                    source,
                    target: BAPTISTE,
                } => Some(*source),
                _ => None,
            })
            .collect();
        assert!(!opened.is_empty(), "{changes:?}");
        assert!(opened.iter().all(|source| source.entity == lamp));
        assert_eq!(closed, opened, "{changes:?}");
    }

    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn translocator_contact_records_the_real_body_and_keeps_the_landed_actor() {
        const HIT: u32 = 0xa000_0101;
        let (mut spawned, flight) = contact_actor(0x0400_0000_0000_1575);
        let struck = ContactKind::Body {
            entity: HIT,
            critical: false,
        };
        spawned.receive_projectile_events(0, terminal_contact(flight, struck));
        let snapshot = spawned
            .actors()
            .next()
            .unwrap()
            .component
            .snapshot()
            .unwrap();
        let script = snapshot
            .instances
            .values()
            .find(|instance| instance.graph == 0x0c1a)
            .unwrap();
        // 0C1A rid12 maps the actual 05D4 parameter03E3 to local536.
        assert_eq!(script.variables[&536], Value::Entity(HIT));
        spawned.advance(1, vec![], [], &[]);
        assert_eq!(spawned.entities(), [flight.entity]);
        assert!(spawned.take_ended_flights().is_empty());
    }

    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn blizzard_terminal_contact_waits_then_requests_its_authored_move() {
        use lucy_physics::mover::{Behaviour, MoveTo, Speed};

        let (mut spawned, flight) = contact_actor(0x0400_0000_0000_0946);
        let state_active = |spawned: &SpawnedEntities, raw| {
            spawned
                .actors()
                .next()
                .unwrap()
                .component
                .snapshot()
                .unwrap()
                .instances
                .values()
                .find(|instance| instance.graph == 0x065e)
                .unwrap()
                .states
                .get(&raw)
                .is_some_and(|state| state.active)
        };
        assert_eq!(spawned.actors().next().unwrap().component.now_ms(), 15);
        assert!(!state_active(&spawned, 8));
        assert!(!state_active(&spawned, 13));
        spawned.receive_projectile_events(0, terminal_contact(flight, FLOOR));
        // 065E's 059D starts Wait/st8 at 15 ms; its 0.2 s is due at215.
        // MoveTo/st0 starts next. Its real MoveEnd, not contact itself,
        // must eventually start ChaseVar/st13 and TrackTargets/st1.
        assert!(state_active(&spawned, 8));
        assert!(!state_active(&spawned, 13));
        assert!(!state_active(&spawned, 1));
        for tick in 1..=12 {
            spawned.advance(tick, vec![], [], &[]);
        }
        assert_eq!(spawned.actors().next().unwrap().component.now_ms(), 207);
        assert!(state_active(&spawned, 8));
        assert!(
            spawned
                .actors_mut()
                .next()
                .unwrap()
                .component
                .take_move_requests(12)
                .is_empty()
        );
        spawned.advance(13, vec![], [], &[]);
        assert!(!state_active(&spawned, 8));
        assert!(state_active(&spawned, 0));
        assert!(!state_active(&spawned, 13));
        assert!(!state_active(&spawned, 1));
        let requests = spawned
            .actors_mut()
            .next()
            .unwrap()
            .component
            .take_move_requests(13);
        let actor = spawned.actors().next().unwrap();
        assert_eq!(actor.component.now_ms(), 223);
        let snapshot = actor.component.snapshot().unwrap();
        let (&instance, script) = snapshot
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == 0x065e)
            .unwrap();
        assert_eq!(script.states[&0].start_ms, 215);
        let [request] = requests.as_slice() else {
            panic!("one authored MoveTo request: {requests:?}");
        };
        assert_eq!(request.instance, instance);
        assert_eq!(request.raw_state, 0);
        assert_eq!(request.activation, script.states[&0].activation);
        // Native STUConfigVarFloat values are f32, widened by the VM.
        assert_eq!(
            request.params,
            Behaviour::MoveTo(MoveTo {
                refresh: false,
                destination: [1.0, 4.0, 3.0],
                surface: [0.0; 3],
                free_spot: false,
                speed: Speed::Seconds(f64::from(0.2_f32)),
                acceleration: 999.0,
                slow_radius: 0.0,
                lateral_seconds: 0.0,
                stuck_distance: f64::from(0.2_f32),
                stuck_seconds: f64::from(0.05_f32),
                exit_horizontal: 0.0,
                exit_vertical: 0.0,
                exit_total: 0.0,
                exit_on_end: true,
                abort_past: false,
            })
        );
        // Actor MoveTo/MoveEnd is the HeroForms-owned movement loose end;
        // do not fabricate a completion to activate the later states.
        assert_eq!(spawned.entities(), [flight.entity]);
    }

    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn dynamite_terminal_contact_runs_the_graphs_zero_speed_state() {
        let (mut spawned, flight) = contact_actor(0x0400_0000_0000_2533);
        assert_eq!(spawned.actors().next().unwrap().world.projectile_speed, 1.0);
        spawned.receive_projectile_events(0, terminal_contact(flight, FLOOR));
        // 1502's 059D branch owns rid62's authored scale0.
        assert_eq!(spawned.actors().next().unwrap().world.projectile_speed, 0.0);
        spawned.advance(1, vec![], [], &[]);
        assert_eq!(spawned.entities(), [flight.entity]);
    }

    /// A flight that ends by its range or lifetime hit nothing: its actor
    /// gets `059D` alone, once, at the end point. Sombra's translocator
    /// (`0C1A` rid2) lives on with its graph, with no struck entity (#536,
    /// `05D4`'s). Moira's orb `1E60` takes no `059D` and goes with its flight.
    /// A flight that is gone without an end (its owner died or left) sends
    /// nothing, and its actor goes with it.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn expiry_does_not_fabricate_a_contact_or_an_immortal_landed_actor() {
        const TRANSLOCATOR: u64 = 0x0400_0000_0000_1575;
        const ORB: u64 = 0x0400_0000_0000_1e60;
        for (definition, ended, stays) in [
            (TRANSLOCATOR, true, true),
            (TRANSLOCATOR, false, false),
            (ORB, true, false),
        ] {
            let (mut spawned, flight) = contact_actor(definition);
            let end = [1.0, 2.0, 7.0];
            if ended {
                spawned.receive_projectile_events(0, [flight_end(flight, end)]);
                let actor = spawned.actors().next().unwrap();
                assert_eq!(actor.world.position, end);
                let snapshot = actor.component.snapshot().unwrap();
                assert!(
                    snapshot
                        .instances
                        .values()
                        .all(|instance| !instance.variables.contains_key(&536))
                );
            }
            spawned.advance(1, vec![], [], &[]);
            assert_eq!(!spawned.entities().is_empty(), stays, "{definition:X}");
            let gone = if stays { vec![] } else { vec![flight.key] };
            assert_eq!(spawned.take_ended_flights(), gone, "{definition:X}");
        }
    }

    /// Hanzo's Dragonstrike arrow `034F` ends 10 m out in the open air: only
    /// its graph `0BA6` makes the dragon, `059D` rid5 → 0.1 s (st0) → rid1,
    /// which creates `02BA` at the graph's own place, zero; its flight is
    /// [`the_dragon_hurts_for_the_controller_of_its_shots_creator`]'s.
    /// Sigma's Accretion rock `18B7` (`1EB9` rid0) stops its search and
    /// removes itself 3 s after its end.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn an_end_without_a_contact_starts_the_dragon_and_the_rocks_removal() {
        const DRAGON: u64 = 0x0400_0000_0000_02ba;
        let run = |spawned: &mut SpawnedEntities, ticks: std::ops::RangeInclusive<u32>| {
            for tick in ticks {
                spawned.advance(tick, vec![body(0xa000_0101, 0, [0.0; 3])], [], &[]);
            }
        };
        let end = [1.0, 2.0, 13.0];
        let (mut spawned, arrow) = contact_actor(0x0400_0000_0000_034f);
        spawned.receive_projectile_events(0, [flight_end(arrow, end)]);
        let dragon = |spawned: &SpawnedEntities| {
            spawned
                .actors()
                .any(|actor| actor.creation.definition == DRAGON)
        };
        // The message came at 15 ms: 100 ms later is 115 ms, in frame 7.
        run(&mut spawned, 1..=6);
        assert!(!dragon(&spawned));
        run(&mut spawned, 7..=7);
        assert!(dragon(&spawned));

        let (mut spawned, rock) = contact_actor(0x0400_0000_0000_18b7);
        spawned.receive_projectile_events(0, [flight_end(rock, end)]);
        let active = |spawned: &SpawnedEntities, raw| {
            spawned.actors().next().is_some_and(|actor| {
                let snapshot = actor.component.snapshot().unwrap();
                snapshot.instances.values().any(|instance| {
                    instance.graph == 0x1eb9
                        && instance.states.get(&raw).is_some_and(|state| state.active)
                })
            })
        };
        // rid1's wait and rid9's burst; rid18's search is over.
        run(&mut spawned, 1..=1);
        assert!(active(&spawned, 0) && active(&spawned, 5));
        assert!(!active(&spawned, 9));
        // 3 s after 15 ms: 3015 ms, in frame 188.
        run(&mut spawned, 2..=187);
        assert_eq!(spawned.entities(), [rock.entity]);
        run(&mut spawned, 188..=189);
        assert!(spawned.entities().is_empty());
    }

    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn removed_successful_projectile_cannot_readmit_from_same_tick_terminal_metadata() {
        let (mut spawned, flight) = contact_actor(0x0400_0000_0000_1575);
        spawned.change_entities(0, [EntityChange::Destroy(flight.entity)]);
        spawned.advance(0, vec![], [], &[flight]);
        assert!(spawned.entities().is_empty());
        assert_eq!(
            spawned.take_projectile_births().collect::<Vec<_>>(),
            [(flight.key, flight.entity)]
        );
        assert!(spawned.take_projectile_births().next().is_none());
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
        let mut spawned = SpawnedEntities::new(graphs, Arc::default(), 0, 0, 0.0, None);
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
        // 00FC's typed entry binds parameter0044 to local587 and0494 to
        // local567; resource IDs are not instance-variable override keys.
        assert!(spawned.play_script(
            &PlayRequest {
                target: ACTOR,
                graph: 0x00fc,
                variables: Variables::new(),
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
        spawned.advance(0, vec![body(SOURCE, 0, [1.0, 2.0, 3.0])], [], &[]);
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

    /// Zarya's Projected Barrier: `025C` rid24 creates `03DA` and rid25
    /// plays `0256` on it with `00F3` the ally (#2390) and `002B` its time.
    /// Its pool is 200 (rid0, no AI controller); rid8 holds it 1.0 ×
    /// `STU_FDBB0B67(#2390)` (the ally's scale, read through the world)
    /// above the ally's root, so a shot along the ally meets its sphere
    /// (`10D7`, radius 1.5) before the ally's body. The ally's aura `025D`
    /// forwards blocked damage as `0055.025`: rid19 → rid20 takes it from
    /// the barrier itself. Its own damage (`0011.025`) goes to Zarya (#27)
    /// as `0146.025` (rid9 → rid10: her energy, `0242`). At zero it dies
    /// natively, rid2 sends `0053` to #40 and rid7 removes it. Sombra's EMP
    /// (`0B32`) takes its rid2 on it, as on every entity with tag `003A`: a
    /// kill of the whole barrier, not the shields-only damage of a body.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn zaryas_projected_barrier_holds_the_ally_converts_damage_and_breaks() {
        use lucy_script::{vitals::Death, vm::GameMessage, weapons::DamageTags};

        const ZARYA: u32 = 0xa000_0101;
        const ALLY: u32 = 0xa000_0201;
        const ENEMY: u32 = 0xa000_0301;
        const BARRIER: u32 = 0x8f00_0042;
        const DEFINITION: u64 = 0x0400_0000_0000_03da;
        const FORWARDED: u64 = 0x0240_0000_0000_0055;
        const ENERGY: u64 = 0x0240_0000_0000_0146;
        const RETIRED: u64 = 0x0240_0000_0000_0053;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let geometry = Arc::new(
            crate::spawn_geometry::SpawnGeometry::load(data.join(crate::spawn_geometry::FILE))
                .unwrap(),
        );
        let mut spawned = SpawnedEntities::new(graphs, Arc::clone(&geometry), 0, 0, 0.0, None);
        let site = Site {
            entity: ZARYA,
            instance: 1,
            graph: 0x025c,
            node: Some(24),
        };
        let bodies = || {
            vec![
                body(ZARYA, 0, [0.0, 1.0, 0.0]),
                body(ALLY, 0, [2.0, 1.0, 3.0]),
            ]
        };
        spawned.change_entities(
            0,
            [EntityChange::Create {
                entity: BARRIER,
                source: site,
                creation: EntityCreation {
                    definition: DEFINITION,
                    position: Some([2.0, 1.0, 3.0]),
                    ..EntityCreation::default()
                },
                hero: 0x02e0_0000_0000_0068,
                team: 0,
                owner: ZARYA & !0xff,
            }],
        );
        // The match's bodies, as the tick before Zarya's PlayScript listed
        // them (the protected body is #2390).
        spawned.advance(0, bodies(), [], &[]);
        assert!(spawned.play_script(
            &PlayRequest {
                target: BARRIER,
                graph: 0x0256,
                variables: Variables::new(),
                parameters: vec![
                    (0x0a40_0000_0000_00f3, Value::Entity(ALLY)),
                    (0x0a40_0000_0000_002b, Value::Float(2.0)),
                ],
                creator: ZARYA,
                caller: ZARYA,
                policy: 0,
                site,
            },
            0
        ));
        spawned.advance(1, bodies(), [], &[]);
        let actor = spawned.actors().next().unwrap();
        assert_eq!(actor.world.vitals.total(), 200.0);
        let frame = actor.model_frame();
        assert_eq!(frame.translation, [2.0, 2.0, 3.0]);
        assert_ne!(actor.world.body_filter & 0x1_0000, 0);
        // Along +z at the ally's chest height: the sphere 1.5 before its
        // centre, 8.5 m out; the ally's 0.4 m capsule would be 9.6 m.
        let hit = geometry
            .cast(
                DEFINITION,
                frame.translation,
                actor.create.rotation.map(f64::from),
                [2.0, 2.0, -7.0],
                [0.0, 0.0, 1.0],
                20.0,
                0.0,
                None,
                0x1081,
                true,
                true,
            )
            .unwrap();
        assert_eq!(hit.distance, 8.5);

        // The ally's aura forwards 30 an enemy brought it.
        let tags = DamageTags::NONE;
        spawned.receive_message(&GameMessage {
            sender: ALLY,
            target: BARRIER,
            message: FORWARDED,
            parameters: Variables::from([
                (0x002a, Value::Float(30.0)),
                (0x0012, Value::Entity(ENEMY)),
                (0x003d, tags.to_value()),
            ]),
        });
        let changes: Vec<_> = spawned
            .take_health_changes()
            .into_iter()
            .map(|change| (change.target, change.instigator, change.amount, change.heal))
            .collect();
        assert_eq!(changes, [(BARRIER, ENEMY, 30.0, false)]);

        let death = Death {
            time: 0.1,
            frame: 1,
            killer: ENEMY,
        };
        let energy = |spawned: &mut SpawnedEntities| {
            spawned
                .take_messages()
                .0
                .into_iter()
                .filter(|message| message.message == ENERGY)
                .map(|message| (message.target, message.parameters.get(&0x2a).cloned()))
                .collect::<Vec<_>>()
        };
        spawned.damage_actor(BARRIER, death, 30.0, tags, None, None, |vitals| {
            vitals.damage_with_floor(30.0, death, None, tags.pools())
        });
        assert_eq!(energy(&mut spawned), [(ZARYA, Some(Value::Float(30.0)))]);
        assert_eq!(spawned.actors().next().unwrap().world.vitals.total(), 170.0);

        assert!(spawned.play_script(
            &PlayRequest {
                target: BARRIER,
                graph: 0x0b32,
                variables: Variables::new(),
                parameters: vec![(0x0a40_0000_0000_002b, Value::Integer(5))],
                creator: ENEMY,
                caller: ENEMY,
                policy: 3,
                site,
            },
            1
        ));
        let changes: Vec<_> = spawned
            .take_health_changes()
            .into_iter()
            .map(|change| {
                (
                    change.target,
                    change.amount,
                    change.kill,
                    change.tags.pools(),
                )
            })
            .collect();
        assert_eq!(
            changes,
            [(BARRIER, 10_000.0, true, lucy_script::vitals::PoolKinds::ALL)]
        );

        // The rest breaks it: native death, 0053 to its owner, removal.
        let broken = spawned
            .damage_actor(BARRIER, death, 170.0, tags, None, None, |vitals| {
                vitals.damage_with_floor(170.0, death, None, tags.pools())
            })
            .unwrap();
        assert!(broken.killed);
        let (messages, _) = spawned.take_messages();
        assert!(
            messages
                .iter()
                .any(|message| message.message == RETIRED && message.target == ZARYA),
            "{messages:?}"
        );
        assert!(spawned.entities().is_empty());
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
    /// new frame with st5 explicitly stopped; st4's 0.5 s later (5 s) the
    /// field removes itself in frame 312 (4992-5007 ms), takes both auras off
    /// and ends its shot. At its opening rid14 counts "Biotic Fields Deployed"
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
        let mut fields = SpawnedEntities::new(Arc::clone(&graphs), Arc::default(), 0, 0, 0.0, None);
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
        );
        let source = AuraSource {
            entity: FIELD_FIRST,
            instance: 1,
            state: 7,
            activation: 1,
        };
        let apply = |target| AuraChange::Apply {
            source: Some(source),
            host: target,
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
                .filter(|&state| {
                    projected
                        .state(1, state)
                        .is_some_and(|state| state.is_active())
                })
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
            fields.advance(tick, candidates(&fields), [], &[]);
            let serial = fields.frame(shot).map(|frame| frame.serial);
            if serial.is_some_and(|serial| serial > 1 + changed.len() as u64) {
                assert_eq!(states(&fields), [2, 3, 8], "{tick}");
                // The end must remain on the wire, but is not a running ring.
                let frame = projected(&fields);
                let fading = frame.state(1, 5).expect("the ring's explicit stopped row");
                assert!(!fading.is_active(), "{tick}: st5 stopped");
                changed.push(tick - OPEN);
            }
            let auras = fields.take_auras();
            if !fields.take_ended().is_empty() {
                let remove = |target| AuraChange::Remove {
                    source,
                    host: target,
                    target,
                };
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
        use lucy_script::vitals::{PoolKind, Vitals};
        const MOIRA: u32 = 0x1000_0010;
        const MOIRA_HERO: u64 = 0x02e0_0000_0000_01a2;
        const OTHER: u32 = 0x1000_0210;
        const ORB: u32 = 0xa00f_0000;
        const ORB_DONE: u64 = 0x0240_0000_0000_060e;
        let data = lucy_testkit::runtime_dir().join("data");
        let graphs = Arc::new(GraphStore::load_runtime(&data, "game_graphs_174.json.gz").unwrap());
        let mut spawned = SpawnedEntities::new(
            Arc::clone(&graphs),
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
        let full_health = Vitals::new(200.0, 0.0, 0.0).health_snapshot();
        let mut hurt = Vitals::empty();
        hurt.add_pool(PoolKind::Health, 200.0, 100.0).unwrap();
        let hurt_health = hurt.health_snapshot();
        let candidates = |spawned: &SpawnedEntities| {
            let mut moira = body(MOIRA, 1, [0.0; 3]);
            moira.spawned = spawned.owned_by(MOIRA);
            moira.health = Some(full_health);
            let mut other = body(OTHER, orb.team, [2.0, 0.0, 0.0]);
            other.health = Some(hurt_health);
            vec![moira, other]
        };
        let key = ProjectileActorKey { shot, index: 0 };
        let flight = [ProjectileActorFlight {
            key,
            entity: ORB,
            owner: MOIRA & !0xff,
            team: 1,
            hero: MOIRA_HERO,
            definition: orb.definition,
            position: [0.0, 1.0, 0.0],
            direction: [0.0, 0.0, 1.0],
            creator: 0xa000_0101,
        }];
        spawned.advance(100, candidates(&spawned), [], &flight);
        assert_eq!(
            spawned.owned_by(MOIRA),
            [OwnedEntity {
                entity: ORB,
                projectile: true,
                position: [0.0, 1.0, 0.0],
                // The orb has no pools.
                health: Some(lucy_script::vitals::HealthSnapshot::default()),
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
            [(key, f64::from(0.275_f32))]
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
            assert_eq!(spawned.runs(ORB), tick < last);
            spawned.advance(tick, candidates(&spawned), [], &flight);
            let (messages, _) = spawned.take_messages();
            let ended = spawned.take_ended_flights();
            if tick < last {
                assert!(messages.is_empty() && ended.is_empty(), "{tick}");
                continue;
            }
            assert_eq!(ended, [key]);
            let [done] = messages.as_slice() else {
                panic!("{messages:?}");
            };
            assert_eq!((done.message, done.target), (ORB_DONE, MOIRA));
        }
        assert!(spawned.owned_by(MOIRA).is_empty());
    }

    #[test]
    fn physical_projectiles_of_one_shot_keep_distinct_ids_and_lifetimes() {
        let definition = 0x0400_0000_0000_1234;
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&serde_json::json!({
                    "version": 1, "graphs": [], "bodies": {}, "missing": [],
                    "entities": { "0x0400000000001234": {
                        "hero": null, "name": "physical", "graphs": [], "pet": true,
                        "manager": null, "weapons": [], "target_tags": []
                    }}
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        // Real derivation omits this empty-root definition from the legacy
        // graph index. Metadata alone must admit both physical identities.
        let mut spawned = SpawnedEntities::new(graphs, Arc::default(), 0, 0, 0.0, None);
        let shot = (
            BodyId {
                entity: 0xa000_0101,
                generation: 7,
            },
            ProjectileToken::server(17),
        );
        let first = ProjectileActorFlight {
            key: ProjectileActorKey { shot, index: 0 },
            entity: 0x8001_0000,
            definition,
            position: [1.0, 2.0, 3.0],
            direction: [0.0, 0.0, 1.0],
            creator: 0xa000_0101,
            hero: 0,
            owner: 0xa000_0100,
            team: 2,
        };
        let second = ProjectileActorFlight {
            key: ProjectileActorKey { shot, index: 1 },
            entity: 0x8001_0001,
            position: [4.0, 5.0, 6.0],
            ..first
        };
        // No live source body exists: ownership must come from birth
        // provenance, never a participant-prefix reconstruction.
        spawned.advance(10, vec![], [], &[first, second]);
        assert_eq!(spawned.entities(), [first.entity, second.entity]);
        assert_eq!(
            spawned.take_projectile_births().collect::<Vec<_>>(),
            [(first.key, first.entity), (second.key, second.entity)]
        );
        assert!(spawned.take_projectile_births().next().is_none());
        assert_eq!(
            spawned
                .actors()
                .map(|actor| actor.world.position)
                .collect::<Vec<_>>(),
            [first.position, second.position],
        );
        assert!(
            spawned
                .actors()
                .all(|actor| actor.world.actor_owner == Some(first.owner))
        );
        // Empty roots still produce a live snapshot: membership is physical,
        // not a consequence of having an active graph instance.
        for actor in spawned.actors() {
            let snapshot = actor.component.snapshot().expect("a live empty-root actor");
            assert!(snapshot.instances.is_empty());
        }
        assert_eq!(
            spawned
                .entity_variables()
                .into_iter()
                .map(|(entity, _)| entity)
                .collect::<Vec<_>>(),
            [first.entity, second.entity],
        );
        let moved = ProjectileActorFlight {
            position: [8.0, 9.0, 10.0],
            ..second
        };
        spawned.advance(11, vec![], [], &[moved]);
        assert!(spawned.take_projectile_births().next().is_none());
        assert_eq!(spawned.entities(), [second.entity]);
        assert_eq!(
            spawned.actors().next().unwrap().world.position,
            moved.position
        );
        assert_eq!(spawned.take_ended_flights(), [first.key]);
        assert_eq!(
            spawned.flight_speeds().collect::<Vec<_>>(),
            [(second.key, 1.0)]
        );
        assert_eq!(
            spawned
                .entity_variables()
                .into_iter()
                .map(|(entity, _)| entity)
                .collect::<Vec<_>>(),
            [second.entity],
        );
        spawned.advance(12, vec![], [], &[]);
        assert!(spawned.entities().is_empty());
        assert!(spawned.entity_variables().is_empty());
        assert_eq!(spawned.take_ended_flights(), [second.key]);
    }

    /// The damaging orb (`1E61.003`, graph `1100`): `02D5` (50 a second)
    /// on the enemy within 4 m, a pool of 200 (four 50s), `STU_D3F71FCF`
    /// st3.
    #[test]
    #[ignore = "requires the derived 104319 data"]
    fn the_damaging_orb_hurts_the_enemy_near_it_until_its_pool_is_spent() {
        orb_spends_its_pool(Orb {
            definition: 0x0400_0000_0000_1e61,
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
            team: 1,
            aura: 0x04a0_0000_0000_02a1,
            rate: Value::Integer(65),
            heal: true,
            pool: 6,
            slow: 4,
        });
    }
}
