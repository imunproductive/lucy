//! Auras: a status a body carries, whose effect is a graph that runs on the
//! body (`053`, [`crate::graph::Aura`]).
//!
//! An aura comes on a body as a new root instance of its graph, whose
//! "aura applied" entry (`STUStatescriptEntryGameMessage` for message
//! `000F`) takes the instigator in `m_B60ABDA4` (`#40`) and the parameters
//! its rows name (`m_params`, keyed by `0A4` identifiers), and runs at once.
//! Biotic Grenade's `0267` runs `0C71`, whose entry takes `0A4:002A` to
//! `#499` and `0A4:0708` to `#18763`, then plays `0B99` on the instigator's
//! ally and `0C72` on its enemy (`STU_53F4CA65`), each with the
//! instigator. Those hold the status (`#8203e` heal boost or `#8202e`
//! anti-heal, the status icon over the nameplate), change the healing the
//! body takes (`CombatModFilter`), heal or damage it and end after their
//! `Wait` (4 s) with the instance (`STU_22926252`).
//!
//! The aura's instance is created with its applier, so its `#27` (the
//! creator, [`CREATOR`]) is the instigator, as are its children's: `0C72`
//! and `0B99` pick their amount by whether an AI controls `#27` (`0C72`
//! node 6: 60 damage, else an AI-scaled value; `0B99` node 7: 100
//! healing; `STU_D3EB8D87` of `STU_DB742151` of `#27`).
//!
//! The entry's `m_FF703F20` takes the message's second entity (`+156`;
//! the client's dispatch `0x7FF78AAA55F0` writes `+152` to `m_B60ABDA4`,
//! `+156` to `m_FF703F20` and the host's vtable `+480` of `+156` to
//! `m_44D0D060`). A message the client sends (SendGameMessage's execute
//! `0x7FF789815F80`) has the sending entity at `+152` and at `+156` the
//! action's `m_8B34E9C3`, else the sending instance's `#27`, else the
//! sender (setters `0x7FF78AAB7E60`, `0x7FF78AAB7E30`; `#27` read by
//! `0x7FF78AAA2E50`). The server's aura message is taken to follow the same
//! rule: `+156` is the ApplyAura instance's `#27`, [`AuraChange::Apply`]'s
//! `creator`. The graphs agree: Mercy's damage boost `006C` (on the
//! beamed body, put there by her weapon `006B`) keeps `#40` and `#41` as
//! Mercy; its Valkyrie chain `10DD` (put on a nearby ally by `006C`) has
//! `#40` the beamed body (its beam starts there) and `#41` Mercy (`#1900e`,
//! "boosted by", is `#40` in `006C` and `#41` in `10DD`); Nano Boost's
//! `0B9F` credits Ana's stats `0413`/`0422` to `#41`. `m_44D0D060` (`#42`
//! in `10DD`) stays unset: what the host's slot gives is open.
//!
//! An aura's own instance expires after `m_7DAE8F10` seconds when above
//! zero; otherwise its graph owns its lifetime. Data-supported inference:
//! `m_CBBA4249 == 2` reapplies to its existing target instance, refreshing
//! that expiry and delivering 000F again. Mei's 0169 needs one persistent
//! hit accumulator; Flashbang 0079 and Helix 0001 still need every 000F.
//! Other modes retain independent instances (their reaction helpers can
//! replace/reuse the reaction through PlayScript).
//!
//! ApplyAura (`STU_431F3FCC`, 59 nodes in 46 graphs) is server-only: no
//! registration of its own (the client runs the base state, codec none)
//! and no client reader of the aura's fields (`tools/who_reads.py
//! STU_76F2C784 m_5A4051BC`, `m_14AA219A`). So its rule is the server's
//! own (not an assumption, as `STU_81A9AB10`'s), modelled after the data: while the state
//! runs, each body its `m_targets` (an entity or an array, mostly a
//! TrackTargets' output) lists gets the aura `m_A76A8CF6` (`STU_0E766B33`)
//! once, dealt by the script's entity, with its `m_params` rows
//! (`STU_814D595E`: a `0A4` identifier and a value, evaluated for each body
//! when it comes in, with the body as parameter 92).
//!
//! The aura's graph runs on the body, or, with `m_3273B2AB` set, on the
//! entity that names: one instance for each body, which its parameters
//! name. Both uses name the owner: Death Blossom's `0044` rid5 (`0045`)
//! and Deadeye's `022F` rid10 (`01EE`), whose volleys fly from their
//! owner's eye or gun to the body in `#536` and read the shooter's
//! variables, which holds only on the shooter (`refs/reports/
//! IDA-questions.md` "Aura instance host"). Assumption: `#40` of such an
//! instance is the script's entity too; neither graph shows it.
//!
//! The aura's instance leaves when the body leaves the list or the state
//! ends, or earlier by the aura's own rule above. The data supports the
//! "while listed" part: the auras of 28 uses have 0 s and graphs that never
//! end (Biotic Field `0258` st7 → `025F` → `0B3C`: a heal rate while the
//! body is in the field), and Nano Boost's (`0B9E` st12 → `0269`) has
//! 99999 s, so the state's end must take it off. The auras of 27 uses have
//! 5 s, and some states hold theirs for longer (Infra-Sight's `0067` 15 s,
//! Mercy's beams). So the 5 s run from the last time the state renewed the
//! aura ([`AuraChange::Renew`]), and only end it when its state went
//! without a word. `m_6D7701B7` (in `0CCC` and `1100` the creator of the
//! owner's shot) is not read.
//! The aura goes to the target's own component through the match
//! ([`World::change_aura`]); the same body can be the target.

use super::*;

/// The game message an aura's graph takes when it comes on a body.
pub const AURA_APPLIED: u64 = 0x0240_0000_0000_000f;

/// The parameter that names the body an ApplyAura's parameters are for.
const AURA_TARGET: u32 = 92;

/// The ApplyAura activation that put an aura on a body: its entity,
/// instance, state and activation.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AuraSource {
    pub entity: u32,
    pub instance: u16,
    pub state: u16,
    pub activation: u16,
}

/// An aura an ApplyAura state puts on a body or takes off it
/// ([`World::change_aura`]), or one a hit puts on it (no source). The
/// match hands it to the target's component ([`Component::change_aura`]).
#[derive(Clone, Debug, PartialEq)]
pub enum AuraChange {
    Apply {
        source: Option<AuraSource>,
        /// The entity the aura's graph runs on: `target`, or the one an
        /// ApplyAura's `m_3273B2AB` names.
        host: u32,
        /// The body the aura is on.
        target: u32,
        /// The aura (`053` GUID).
        aura: u64,
        instigator: u32,
        /// The entity the aura entry's `m_FF703F20` takes: the applying
        /// instance's creator (`#27`), else the instigator.
        creator: u32,
        /// The parameters (`0A4` GUID and value).
        parameters: Vec<(u64, Value)>,
    },
    /// The body is still listed: the aura's own time limit starts again.
    Renew {
        source: AuraSource,
        host: u32,
        target: u32,
        aura: u64,
    },
    Remove {
        source: AuraSource,
        host: u32,
        target: u32,
    },
}

impl AuraChange {
    /// The entity whose component takes it.
    pub fn host(&self) -> u32 {
        match *self {
            Self::Apply { host, .. } | Self::Renew { host, .. } | Self::Remove { host, .. } => host,
        }
    }
}

impl Component {
    /// Run the aura `aura` (a `053` GUID) that is on `target` here (this
    /// body's own, or another's it hosts), dealt by `instigator` for `creator` ([`AuraChange::Apply`]), with the
    /// parameters an ApplyAura names (`0A4` GUID and value). Returns the
    /// aura's instance; none when the bundle lacks the aura or its graph.
    pub fn apply_aura(
        &mut self,
        aura: u64,
        target: u32,
        instigator: u32,
        creator: u32,
        parameters: &[(u64, Value)],
        world: &mut impl World,
    ) -> Result<Option<u16>, InitFault> {
        let Some(found) = self.graphs.aura(aura).copied() else {
            return Ok(None);
        };
        let Some(graph) = found
            .graph
            .filter(|&graph| self.graphs.graph(graph).is_some())
        else {
            return Ok(None);
        };
        let existing = found
            .reapply
            .then(|| {
                self.machine
                    .aura_instances
                    .get(&(aura, target))
                    .copied()
                    .filter(|id| self.machine.snapshot.instances.contains_key(id))
            })
            .flatten();
        let id = match existing {
            Some(id) => id,
            None => {
                u16::try_from(self.machine.next_id).map_err(|_| InitFault::InstanceIdExhausted)?
            }
        };
        let mut applied = false;
        self.run(erase(world), |vm| {
            if existing.is_none() && !vm.create(id, graph, None, Variables::new(), instigator)? {
                return Ok(());
            }
            applied = true;
            if found.reapply {
                vm.machine.aura_instances.insert((aura, target), id);
            }
            vm.limit_aura(id, found.seconds)?;
            vm.start_aura(id, instigator, creator, parameters)?;
            vm.run()
        })?;
        Ok(applied.then_some(id))
    }

    /// Apply an aura change for this body: put the aura on it
    /// ([`Self::apply_aura`]), keeping which ApplyAura put it there, or
    /// take off the aura that ApplyAura put there (its instance, unless it
    /// already left). Returns whether anything changed.
    pub fn change_aura(
        &mut self,
        change: &AuraChange,
        world: &mut impl World,
    ) -> Result<bool, InitFault> {
        match change {
            AuraChange::Apply {
                source,
                target,
                aura,
                instigator,
                creator,
                parameters,
                ..
            } => {
                let created =
                    self.apply_aura(*aura, *target, *instigator, *creator, parameters, world)?;
                if let (Some(source), Some(id)) = (source, created) {
                    self.machine.applied_auras.insert((*source, *target), id);
                }
                Ok(created.is_some())
            }
            AuraChange::Renew {
                source,
                target,
                aura,
                ..
            } => {
                let Some(&id) = self.machine.applied_auras.get(&(*source, *target)) else {
                    return Ok(false);
                };
                let Some(found) = self.graphs.aura(*aura).copied() else {
                    return Ok(false);
                };
                if !self.machine.snapshot.instances.contains_key(&id) {
                    return Ok(false);
                }
                self.run(erase(world), |vm| vm.limit_aura(id, found.seconds))?;
                Ok(true)
            }
            AuraChange::Remove { source, target, .. } => {
                let Some(id) = self.machine.applied_auras.remove(&(*source, *target)) else {
                    return Ok(false);
                };
                if !self.machine.snapshot.instances.contains_key(&id) {
                    return Ok(false);
                }
                self.run(erase(world), |vm| {
                    vm.post(id, Event::ExitInstance)?;
                    vm.run()
                })?;
                Ok(true)
            }
        }
    }
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    /// The aura's instance ends `seconds` from now, whatever its limit was
    /// before; with 0 it has none.
    fn limit_aura(&mut self, id: u16, seconds: f64) -> Result<(), InitFault> {
        self.machine
            .queues
            .retain(id, |_, event| !matches!(event, Event::ExitInstance));
        if seconds > 0.0 {
            let delay = (seconds * 1000.0).round() as u64;
            self.post_after(id, delay, Event::ExitInstance)?;
        }
        Ok(())
    }

    /// The instance's `#27`: written, else the entity it was created with.
    pub(super) fn creator_of(&self, id: u16) -> u32 {
        match self.machine.value(VarKey::Instance(id, CREATOR), None) {
            Value::Null => self.source_of(id),
            written => expr::to_entity(&written).unwrap_or(0),
        }
    }

    /// Each "aura applied" entry of the new instance takes the instigator,
    /// the creator and its parameters, then runs.
    fn start_aura(
        &mut self,
        id: u16,
        instigator: u32,
        creator: u32,
        parameters: &[(u64, Value)],
    ) -> Result<(), InitFault> {
        let graph = self.graph(id);
        for node in graph
            .message_nodes(AURA_APPLIED)
            .filter(|node| node.class == "STUStatescriptEntryGameMessage")
        {
            for row in array_field(&node.fields, "m_params") {
                let Some(key) = row.get("m_B5051BCE").and_then(asset_guid) else {
                    continue;
                };
                if let Some((_, value)) = parameters.iter().find(|(name, _)| *name == key)
                    && !self.write_output(id, node, field(row, "m_out_Var"), value.clone())?
                {
                    return Ok(());
                }
            }
            let source = field(&node.fields, "m_B60ABDA4");
            if expr::valid_entity(instigator)
                && !self.write_output(id, node, source, Value::Entity(instigator))?
            {
                return Ok(());
            }
            let creator = if expr::valid_entity(creator) {
                creator
            } else {
                instigator
            };
            if expr::valid_entity(creator)
                && !self.write_output(
                    id,
                    node,
                    field(&node.fields, "m_FF703F20"),
                    Value::Entity(creator),
                )?
            {
                return Ok(());
            }
            if !field(&node.fields, "m_44D0D060").is_null() {
                self.assume(
                    self.site(id, node),
                    "STUStatescriptEntryGameMessage m_44D0D060",
                    "unset",
                );
            }
            self.follow(id, node, "m_outPlug", None, 0)?;
        }
        Ok(())
    }

    /// ApplyAura's begin and tick: the aura on each body that came into
    /// `m_targets`, off each body that left it, and renewed on each that
    /// stays, when half of the aura's time limit has passed.
    pub(super) fn refresh_auras(&mut self, key: StateKey, node: &Node) -> Result<(), InitFault> {
        let id = key.instance;
        let mut listed = self.listed_entities(key, node, "m_targets");
        // A body that left the match takes along the aura it hosts; one that
        // another entity hosts has to go here (Deadeye's search keeps the
        // enemies it locked).
        if !field(&node.fields, "m_3273B2AB").is_null() {
            let site = self.site(id, node);
            listed.retain(|&entity| self.world.entity_exists(site, entity) != Some(false));
        }
        let aura = match self.evaluate(id, node, field(&node.fields, "m_A76A8CF6"), Some(key)) {
            Some(Value::Asset(aura)) => Some(aura),
            _ => None,
        };
        let limit = aura
            .and_then(|aura| self.graphs.aura(aura))
            .map_or(0.0, |found| found.seconds);
        let now = self.machine.now_ms;
        let state = self.state(key).expect("active ApplyAura");
        let source = AuraSource {
            entity: self.machine.snapshot.entity,
            instance: id,
            state: key.raw,
            activation: state.activation,
        };
        let renewed: Vec<u32> = state
            .tracked
            .iter()
            .filter(|seen| {
                limit > 0.0
                    && now.saturating_sub(seen.since_ms) as f64 >= limit * 500.0
                    && listed.contains(&seen.entity)
            })
            .map(|seen| seen.entity)
            .collect();
        let left: Vec<u32> = state
            .tracked
            .iter()
            .map(|seen| seen.entity)
            .filter(|entity| !listed.contains(entity))
            .collect();
        let came: Vec<u32> = listed
            .into_iter()
            .filter(|&entity| !state.tracked.iter().any(|seen| seen.entity == entity))
            .collect();
        if left.is_empty() && came.is_empty() && renewed.is_empty() {
            return Ok(());
        }
        let site = self.site(id, node);
        let mut taken = true;
        if let Some(aura) = aura {
            for &target in &renewed {
                let host = self
                    .machine
                    .aura_hosts
                    .get(&(source, target))
                    .copied()
                    .unwrap_or(target);
                taken &= self.world.change_aura(
                    site,
                    AuraChange::Renew {
                        source,
                        host,
                        target,
                        aura,
                    },
                );
            }
        }
        for &target in &left {
            taken &= self.remove_aura(site, source, target);
        }
        let mut applied = Vec::new();
        if !came.is_empty()
            && let Some(aura) = aura
        {
            let named = match field(&node.fields, "m_3273B2AB") {
                Json::Null => None,
                config => self
                    .evaluate(id, node, config, Some(key))
                    .and_then(|value| expr::to_entity(&value))
                    .filter(|&entity| expr::valid_entity(entity)),
            };
            let creator = self.creator_of(id);
            if !field(&node.fields, "m_6D7701B7").is_null() {
                self.assume(site, "STU_431F3FCC m_6D7701B7", "not read");
            }
            let outer = self.parameters.clone();
            for &target in &came {
                let mut own = outer.as_deref().cloned().unwrap_or_default();
                own.insert(AURA_TARGET, Value::Entity(target));
                self.parameters = Some(Arc::new(own));
                let mut parameters = Vec::new();
                for row in array_field(&node.fields, "m_params") {
                    let Some(name) = row.get("m_B5051BCE").and_then(asset_guid) else {
                        continue;
                    };
                    if let Some(value) = self.evaluate(id, node, field(row, "m_value"), Some(key)) {
                        parameters.push((name, value));
                    }
                }
                let host = named.unwrap_or(target);
                if host != target {
                    self.machine.aura_hosts.insert((source, target), host);
                }
                taken &= self.world.change_aura(
                    site,
                    AuraChange::Apply {
                        source: Some(source),
                        host,
                        target,
                        aura,
                        instigator: source.entity,
                        creator,
                        parameters,
                    },
                );
            }
            self.parameters = outer;
            applied = came;
        }
        if !taken {
            self.assume(site, &node.class, "no effect (the world applies no aura)");
        }
        let state = self.state_mut(key).expect("active ApplyAura");
        state.tracked.retain(|seen| !left.contains(&seen.entity));
        for seen in &mut state.tracked {
            if renewed.contains(&seen.entity) {
                seen.since_ms = now;
            }
        }
        state
            .tracked
            .extend(applied.into_iter().map(|entity| TrackedTarget {
                entity,
                since_ms: now,
            }));
        Ok(())
    }

    /// ApplyAura ended, or its instance went: its auras come off every body
    /// it put them on.
    pub(super) fn end_auras(&mut self, key: StateKey) {
        let Some(state) = self.state(key) else {
            return;
        };
        let source = AuraSource {
            entity: self.machine.snapshot.entity,
            instance: key.instance,
            state: key.raw,
            activation: state.activation,
        };
        let targets: Vec<u32> = state.tracked.iter().map(|seen| seen.entity).collect();
        let node = self
            .graph(key.instance)
            .state(usize::from(key.raw))
            .expect("ApplyAura");
        let site = self.site(key.instance, node);
        for target in targets {
            self.remove_aura(site, source, target);
        }
    }

    /// Takes the aura `source` put on `target` off, where its graph runs.
    fn remove_aura(&mut self, site: Site, source: AuraSource, target: u32) -> bool {
        let host = self
            .machine
            .aura_hosts
            .remove(&(source, target))
            .unwrap_or(target);
        self.world.change_aura(
            site,
            AuraChange::Remove {
                source,
                host,
                target,
            },
        )
    }
}
