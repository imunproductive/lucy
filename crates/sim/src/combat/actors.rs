//! Native model contacts and health changes on the shared actor registry.

use super::*;
use crate::{
    spawn_geometry::{ModelHit, SpawnGeometry},
    spawned::Actor,
};
use lucy_physics::contact::math::ContactFrame;
use lucy_script::{
    expr::team_from_filter,
    vm::{BodyTrail, ModelActor, Surroundings},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ActorContact {
    pub(super) entity: u32,
    pub(super) model: ModelHit,
}

/// Current authoritative actor-model query, independent of projectile identity.
pub(super) struct ModelQuery {
    pub origin: Vec3,
    pub direction: Vec3,
    pub reach: f64,
    pub radius: f64,
    pub source: Option<u32>,
    pub ray_profile: Option<u64>,
}

/// Ownership is a relation, not a fabricated living-body candidate. The
/// component26 word supplies the actor's team; component72 supplies its owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ActorParty {
    entity: u32,
    team: i64,
}

impl ActorParty {
    fn hostile_to(self, source: Option<Self>, free_for_all: bool) -> bool {
        let Some(source) = source else {
            return true;
        };
        self.entity != source.entity
            && (free_for_all
                || matches!(self.team, -1 | 4)
                || matches!(source.team, -1 | 4)
                || self.team != source.team)
    }
}

pub(super) fn body_party(players: &[PlayerSlot], bots: &[Bot], entity: u32) -> Option<ActorParty> {
    if let Some(slot) = players.iter().find(|slot| {
        slot.target.body == entity
            || slot.target.body & !0xff == entity
            || slot.target.ai.is_some_and(|ai| ai.entity == entity)
    }) {
        return Some(ActorParty {
            entity: slot.target.body,
            team: i64::from(slot.target.team),
        });
    }
    bots.iter().enumerate().find_map(|(slot, bot)| {
        (bot.entity == entity || bot_controller_entity(slot).ok() == Some(entity)).then_some(
            ActorParty {
                entity: bot.entity,
                team: i64::from(bot.spawn.team),
            },
        )
    })
}

fn actor_party(actor: &Actor, resolve: &impl Fn(u32) -> Option<ActorParty>) -> ActorParty {
    let owner = actor
        .world
        .actor_owner
        .or(actor.creation.owner)
        .filter(|&entity| lucy_script::expr::valid_entity(entity))
        .unwrap_or(actor.entity);
    ActorParty {
        entity: resolve(owner).map_or(owner, |party| party.entity),
        team: team_from_filter(actor.world.body_filter),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn query_actors(
    spawned: &mut SpawnedEntities,
    geometry: &SpawnGeometry,
    request: &ModelQuery,
    body_mask: u16,
    hit_shapes: bool,
    deny: u64,
    free_for_all: bool,
    source: Option<ActorParty>,
    resolve: impl Fn(u32) -> Option<ActorParty>,
) -> io::Result<Option<ActorContact>> {
    let mut nearest: Option<ActorContact> = None;
    spawned.try_for_each_actor(|actor| {
        if !geometry.has_model(actor.creation.definition)
            || actor.filter_word() & deny != 0
            || !actor.native_model_enabled()?
        {
            return Ok(());
        }
        let hostile = actor_party(actor, &resolve).hostile_to(source, free_for_all);
        // Category0 is the native model-query list, not a physics category.
        // Its routing group and the profile's hit-shape bit are both required.
        let model_shapes = hit_shapes && actor.world.body_filter & 0x1_0000 != 0;
        let reach = nearest.map_or(request.reach, |hit| hit.model.distance);
        // Actor::model_frame is its own rigid component1 pose, not the
        // parent's affine bone frame. Attachment publishes this translation
        // and create.rotation together from the same solved native pose.
        let frame = actor.model_frame();
        let hit = geometry.cast(
            actor.creation.definition,
            frame.translation,
            actor.create.rotation.map(f64::from),
            request.origin,
            request.direction,
            reach,
            request.radius,
            request.ray_profile,
            body_mask,
            model_shapes,
            hostile,
        );
        if let Some(model) = hit
            && nearest.is_none_or(|hit| model.distance < hit.model.distance)
        {
            nearest = Some(ActorContact {
                entity: actor.entity,
                model,
            });
        }
        Ok(())
    })?;
    Ok(nearest)
}

impl Combat {
    /// What a wave's front meets beside the map and the bodies, and where
    /// the bodies were (`lucy_script` `vm/wave_front.rs`), as recorded this
    /// tick.
    pub fn surroundings(&mut self, scene: &PreparedScene) -> io::Result<Surroundings> {
        let geometry = scene.spawn_geometry();
        let free_for_all = scene.map().free_for_all;
        let mut around = Surroundings::default();
        let players = &self.players;
        let resolve = |entity| body_party(players, scene.bots(), entity);
        self.spawned.try_for_each_actor(|actor| {
            if !geometry.has_model(actor.creation.definition) || !actor.native_model_enabled()? {
                return Ok(());
            }
            let party = actor_party(actor, &resolve);
            around.actors.push(ModelActor {
                entity: actor.entity,
                definition: actor.creation.definition,
                party: party.entity,
                team: if free_for_all { 4 } else { party.team },
                filter: actor.filter_word(),
                tags: actor.world.target_tags.clone(),
                frame: ContactFrame {
                    translation: actor.model_frame().translation.map(|lane| lane as f32),
                    rotation: actor.create.rotation,
                },
            });
            Ok(())
        })?;
        let trail = |entity, history: &TargetHistory| BodyTrail {
            entity,
            feet: history.trail(),
        };
        around.trails.extend(
            players
                .iter()
                .map(|slot| trail(slot.target.body, &slot.history)),
        );
        around.trails.extend(
            scene
                .bots()
                .iter()
                .zip(&self.targets)
                .map(|(bot, target)| trail(bot.entity, &target.history)),
        );
        Ok(around)
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_actor_health(
    spawned: &mut SpawnedEntities,
    modified: &mut Vec<GameMessage>,
    held_invincible: &[u32],
    source: Death,
    impact: &Impact,
    heal: bool,
    amount: f64,
    mut tags: DamageTags,
    direction: Option<Vec3>,
) {
    let (invulnerable, invincible, unkillable, scaled) = spawned
        .with_actor(impact.entity, |actor| {
            let invulnerable = actor.world.effects.invulnerable();
            let invincible = held_invincible.contains(&actor.entity)
                || actor.world.effects.invincible(actor.entity);
            let scaled = actor.combat_scale(
                if heal { HEALING_TAKEN } else { DAMAGE_TAKEN },
                &mut tags,
                source.killer,
            );
            if heal {
                actor
                    .world
                    .vitals
                    .heal_pools(scaled.apply(amount), impact.pools);
            }
            (
                invulnerable,
                invincible,
                actor.world.effects.unkillable(),
                scaled,
            )
        })
        .expect("actor health target was resolved before dealt modifiers");
    if heal || !invincible {
        modified.extend(scaled.notices(amount, source.killer));
    }
    if !heal && !invulnerable {
        let amount = scaled.apply(amount);
        // An actor dies natively at zero, as a body does: Reinhardt's
        // `0096` rid0, Zarya's `0256` rid2 and Mei's `0636` rid5 retire
        // theirs on its own #478e. Unless an Unkillable state (`61FE0F01`,
        // Brigitte's `0EE4` rid34, Sigma's `1A2A` rid36) holds it at its
        // floor: then its graph breaks and regenerates it. An Invincible
        // state (`D07EBF01`: Brigitte's `0EE4` rid61, Sigma's recalled
        // `1A2A` rid77) keeps it whole: the hit is a contact only.
        spawned.damage_actor(
            impact.entity,
            source,
            amount,
            tags,
            direction,
            impact.loadout,
            |vitals| {
                if invincible {
                    lucy_script::vitals::Damage::default()
                } else {
                    vitals.damage_with_floor(amount, source, unkillable, tags.pools())
                }
            },
        );
    }
}

impl Combat {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_actor_impact(
        &mut self,
        scene: &PreparedScene,
        shooter: Shooter,
        world_tick: Option<u32>,
        context: ShotContext,
        impact: &Impact,
        launched: Option<&[CombatMod]>,
        graph_heal: Option<bool>,
    ) -> bool {
        let Some(actor) = self
            .spawned
            .actors()
            .find(|actor| actor.entity == impact.entity)
        else {
            return false;
        };
        let target = actor_party(actor, &|entity| {
            body_party(&self.players, scene.bots(), entity)
        });
        let position = actor.model_frame().translation;
        let source = self.actor_source_party(scene, shooter.source);
        let heal = graph_heal
            .unwrap_or_else(|| !target.hostile_to(Some(source), scene.map().free_for_all));
        let amount = if heal { impact.heal } else { impact.damage };
        let (amount, tags) = self.dealt(
            scene,
            shooter,
            impact.entity,
            heal,
            amount,
            impact.tags,
            launched,
        );
        let direction = self
            .feet(scene, shooter.source)
            .and_then(|from| damage_direction(from, position));
        apply_actor_health(
            &mut self.spawned,
            &mut self.modified,
            &self.invincible,
            Death {
                time: context.now.as_secs_f64(),
                frame: world_tick.unwrap_or(context.tick),
                killer: shooter.source,
            },
            impact,
            heal,
            amount,
            tags,
            direction,
        );
        true
    }

    pub(super) fn actor_source_party(&self, scene: &PreparedScene, entity: u32) -> ActorParty {
        if let Some(party) = body_party(&self.players, scene.bots(), entity) {
            return party;
        }
        if let Some(actor) = self.spawned.actors().find(|actor| actor.entity == entity) {
            return actor_party(actor, &|entity| {
                body_party(&self.players, scene.bots(), entity)
            });
        }
        ActorParty { entity, team: -1 }
    }

    pub(super) fn actor_query(
        &mut self,
        scene: &PreparedScene,
        request: &ModelQuery,
    ) -> io::Result<Option<ActorContact>> {
        let source = request
            .source
            .map(|entity| self.actor_source_party(scene, entity));
        let players = &self.players;
        query_actors(
            &mut self.spawned,
            scene.spawn_geometry(),
            request,
            scene.ray_body_mask(request.ray_profile),
            scene.ray_meets_bodies(request.ray_profile),
            scene.ray_deny_mask(request.ray_profile),
            scene.map().free_for_all,
            source,
            |entity| body_party(players, scene.bots(), entity),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lucy_script::{
        graph::GraphStore,
        vm::{EntityCreation, Site},
    };
    use serde_json::json;

    const OWNER: u32 = 0xa000_0101;
    const OTHER: u32 = 0xa000_0201;
    const MODEL: u64 = 0x0400_0000_0000_0001;
    const DISABLED: u64 = 0x0400_0000_0000_0002;
    const PHYSICS: u64 = 0x0400_0000_0000_0003;
    const ALTERNATE: u64 = 0x0690_0000_0000_0002;

    fn fixture() -> (SpawnedEntities, Arc<SpawnGeometry>) {
        // Each definition authors STUPetComponent: component72 then names
        // the creation's owner (the foundation writes it only for pets).
        let body = |graph| {
            json!({
                "hero":null,"name":"query fixture","manager":null,"weapons":[],
                "pet":true,
                "graphs":[{"graph":graph,"m_1EB5A024":null,"m_75408640":0}]
            })
        };
        // A barrier's graph as Reinhardt's `0096`: the victim's 0011 into
        // #900e, and rid0's switch on its own #478e whose subgraph removes
        // it (rid1 `STU_523EE38D`); with `unkillable`, also Brigitte's
        // `0EE4` rid34 Unkillable state on itself; last, the contact
        // `00C8` into #901e.
        let barrier = |index: u32, unkillable: bool| {
            let mut nodes = vec![
                json!({
                    "pos":0,"class":"STUStatescriptEntryGameMessage","uid":0,"rid":0,
                    "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                        "m_gameMessage":{"m_gameMessage":"0x0240000000000011"},
                        "m_params":[{"m_B5051BCE":"0x0A40000000000013",
                            "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":900,"m_60DB8F99":true}}]
                    }
                }),
                json!({
                    "pos":1,"class":"STUStatescriptEntry","uid":1,"rid":1,
                    "remote":-1,"state":null,"client_only":false,"server_only":false,
                    "fields":{"m_outPlug":{"$":"Plug","links":
                        if unkillable { json!([[2,"m_beginPlug"],[4,"m_beginPlug"]]) }
                        else { json!([[2,"m_beginPlug"]]) }}}
                }),
                json!({
                    "pos":2,"class":"STUStatescriptStateBooleanSwitch","uid":2,"rid":2,
                    "remote":-1,"state":0,"client_only":false,"server_only":false,"fields":{
                        "m_2BBEEAB8":true,"m_ADEB6E05":false,
                        "m_condition":{"$":"STUConfigVarDynamic","m_identifier":478,"m_60DB8F99":true},
                        "m_trueSubgraphPlug":{"$":"Plug","links":[[3,"m_inPlug"]],"m_FF3DAF1E":[]}
                    }
                }),
                json!({
                    "pos":3,"class":"STU_523EE38D","uid":3,"rid":3,
                    "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                        "m_2BBEEAB8":false,"m_ADEB6E05":true,
                        "m_entity":{"$":"STU_B5A0CAF0"}
                    }
                }),
            ];
            if unkillable {
                nodes.push(json!({
                    "pos":4,"class":"STU_61FE0F01","uid":4,"rid":4,
                    "remote":-1,"state":1,"client_only":false,"server_only":false,"fields":{
                        "m_2BBEEAB8":true,"m_ADEB6E05":false,
                        "m_target":{"$":"STU_B5A0CAF0"},
                        "m_69603948":{"$":"STUConfigVarBool","m_value":1}
                    }
                }));
            }
            let contact = nodes.len();
            nodes.push(json!({
                "pos":contact,"class":"STUStatescriptEntryGameMessage","uid":contact,"rid":contact,
                "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                    "m_gameMessage":{"m_gameMessage":"0x02400000000000C8"},
                    "m_params":[{"m_B5051BCE":"0x0A40000000000013",
                        "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":901,"m_60DB8F99":true}}]
                }
            }));
            json!({
                "index":index,"items":nodes.len(),
                "states":if unkillable { json!([2, 4]) } else { json!([2]) },
                "entries":[0, 1, contact],"remote":[],"sync_vars":[],
                "containers":{},"unknown_nodes":[],"fields":{},"nodes":nodes,
                "header":{"m_nodesBitCount":3,"m_statesBitCount":1,
                    "m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1}
            })
        };
        let graphs = Arc::new(GraphStore::from_json(&serde_json::to_vec(&json!({
            "version":1,"bodies":{},"missing":[],
            "entities":{
                "0x0400000000000001":body(42),
                "0x0400000000000002":body(43),
                "0x0400000000000003":body(42),
                "0x0400000000000004":body(44),
                "0x0400000000000005":body(45),
                "0x0400000000000006":body(46)
            },
            "graphs":[{
                "index":42,"items":1,"states":[],"entries":[0],"remote":[],"sync_vars":[],
                "containers":{},"unknown_nodes":[],"fields":{},"nodes":[{
                    "pos":0,"class":"STUStatescriptEntryGameMessage","uid":0,"rid":0,
                    "remote":-1,"state":null,"client_only":false,"server_only":false,"fields":{
                        "m_gameMessage":{"m_gameMessage":"0x0240000000000011"},
                        "m_params":[{"m_B5051BCE":"0x0A40000000000013",
                            "m_out_Var":{"$":"STUConfigVarDynamic","m_identifier":900,"m_60DB8F99":true}}]
                    }
                }],
                "header":{"m_nodesBitCount":1,"m_statesBitCount":1,
                    "m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1}
            },{
                "index":43,"items":2,"states":[0],"entries":[1],"remote":[],"sync_vars":[],
                "containers":{},"unknown_nodes":[],"fields":{},
                "header":{"m_nodesBitCount":1,"m_statesBitCount":1,
                    "m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1},
                "nodes":[{
                    "pos":0,"class":"STU_33A46033","uid":0,"rid":0,"remote":-1,"state":0,
                    "client_only":false,"server_only":false,"fields":{
                        "m_2BBEEAB8":true,"m_ADEB6E05":false,"m_7E42F868":true}
                },{
                    "pos":1,"class":"STUStatescriptEntry","uid":1,"rid":1,
                    "remote":-1,"state":null,"client_only":false,"server_only":false,
                    "fields":{"m_outPlug":{"$":"Plug","links":[[0,"m_beginPlug"]]}}
                }]
            },{
                "index":44,"items":2,"states":[0],"entries":[1],"remote":[],"sync_vars":[],
                "containers":{},"unknown_nodes":[],"fields":{},
                "header":{"m_nodesBitCount":1,"m_statesBitCount":1,
                    "m_remoteSyncNodesBitCount":1,"m_syncVarsBitCount":1},
                "nodes":[{
                    "pos":0,"class":"STUStatescriptStateCombatModFilter","uid":0,"rid":0,
                    "remote":-1,"state":0,"client_only":false,"server_only":true,"fields":{
                        "m_2BBEEAB8":true,"m_ADEB6E05":false,
                        "m_60703B1E":format!("0x{DAMAGE_TAKEN:016X}"),
                        "m_50530EAB":{"$":"STUConfigVarFloat","m_value":0.5},"m_41B10FF2":1,
                        "m_6AA5D70F":{"$":"STUConfigVarFilter","m_27CF71D5":2}
                    }
                },{
                    "pos":1,"class":"STUStatescriptEntry","uid":1,"rid":1,
                    "remote":-1,"state":null,"client_only":false,"server_only":false,
                    "fields":{"m_outPlug":{"$":"Plug","links":[[0,"m_beginPlug"]]}}
                }]
            }, barrier(45, false), barrier(46, true)]
        })).unwrap()).unwrap());
        let geometry = Arc::new(
            SpawnGeometry::from_json(
                r#"{
            "0x0400000000000001":{
                "parts":[{"category":0,"kind":"sphere","mask":65535,
                    "material":0,"surface_flags":0,"center":[0,0,0],"radius":1}],
                "receiver":{"result_a":0,"result_b":7,"overrides":[
                    {"profiles":["0x0690000000000002"],"result_a":1,"result_b":0}
                ]}
            },
            "0x0400000000000002":{
                "parts":[{"category":0,"kind":"sphere","mask":65535,
                    "material":0,"surface_flags":0,"center":[0,0,0],"radius":1}],
                "receiver":{"result_a":0,"result_b":7,"overrides":[]}
            },
            "0x0400000000000003":{
                "parts":[{"category":256,"kind":"sphere","mask":65535,
                    "material":0,"surface_flags":0,"center":[0,0,0],"radius":1}],
                "receiver":{"result_a":1,"result_b":13,"overrides":[]}
            }
        }"#,
            )
            .unwrap(),
        );
        let spawned = SpawnedEntities::new(graphs, Arc::clone(&geometry), 0, 0, 0.0, None);
        (spawned, geometry)
    }

    fn spawn(spawned: &mut SpawnedEntities, definition: u64, owner: u32, team: i64, z: f64) -> u32 {
        spawned
            .spawn_contact(
                0,
                Site {
                    entity: OWNER,
                    instance: 1,
                    graph: 42,
                    node: None,
                },
                EntityCreation {
                    definition,
                    owner: Some(owner),
                    position: Some([0.0, 0.0, z]),
                    ..EntityCreation::default()
                },
                0,
                team,
                OWNER & !0xff,
            )
            .unwrap()
    }

    fn request() -> ModelQuery {
        ModelQuery {
            origin: [0.0; 3],
            direction: [0.0, 0.0, 1.0],
            reach: 20.0,
            radius: 0.0,
            source: Some(OWNER),
            ray_profile: None,
        }
    }

    fn resolve(entity: u32) -> Option<ActorParty> {
        match entity {
            OWNER => Some(ActorParty {
                entity: OWNER,
                team: 0,
            }),
            OTHER => Some(ActorParty {
                entity: OTHER,
                team: 1,
            }),
            _ => None,
        }
    }

    fn cast(
        spawned: &mut SpawnedEntities,
        geometry: &SpawnGeometry,
        request: &ModelQuery,
        mask: u16,
        shapes: bool,
        ffa: bool,
    ) -> Option<ActorContact> {
        query_actors(
            spawned,
            geometry,
            request,
            mask,
            shapes,
            crate::hitscan::RayProfiles::default().deny_mask(request.ray_profile),
            ffa,
            resolve(OWNER),
            resolve,
        )
        .unwrap()
    }

    #[test]
    fn actor_queries_honor_native_control_profile_routing_owner_and_full_physics_mask() {
        let (mut spawned, geometry) = fixture();
        // The creator is OWNER, but component72 explicitly names OTHER.
        // Treating the creator or shooter as a fake actor candidate fails.
        let actor = spawn(&mut spawned, MODEL, OTHER, 1, 8.0);
        let _disabled = spawn(&mut spawned, DISABLED, OTHER, 1, 3.0);
        let query = request();
        let hit = cast(&mut spawned, &geometry, &query, 0, true, false).unwrap();
        assert_eq!(hit.entity, actor);
        assert_eq!(hit.model.distance, 7.0);
        assert_eq!(hit.model.receiver, 7);
        assert!(cast(&mut spawned, &geometry, &query, 0, false, false).is_none());
        spawned
            .actors_mut()
            .find(|item| item.entity == actor)
            .unwrap()
            .world
            .body_filter &= !0x1_0000;
        assert!(cast(&mut spawned, &geometry, &query, 0, true, false).is_none());
        spawned
            .actors_mut()
            .find(|item| item.entity == actor)
            .unwrap()
            .world
            .body_filter |= 0x1_0000;
        assert!(
            cast(
                &mut spawned,
                &geometry,
                &ModelQuery {
                    ray_profile: Some(ALTERNATE),
                    ..query
                },
                0,
                true,
                false
            )
            .is_none()
        );
        // Own actors are not blanket-rejected: this profile admits a
        // nonhostile receiver result, preserving its exact native flags.
        let own = spawn(&mut spawned, MODEL, OWNER, 0, 5.0);
        let own_hit = cast(
            &mut spawned,
            &geometry,
            &ModelQuery {
                ray_profile: Some(ALTERNATE),
                ..query
            },
            0,
            true,
            false,
        )
        .unwrap();
        assert_eq!(own_hit.entity, own);
        assert_eq!(own_hit.model.receiver, 1);
        assert_eq!(
            cast(&mut spawned, &geometry, &query, 0, true, true)
                .unwrap()
                .entity,
            actor
        );
        // An explicitly absent component72 owner is not the graph's
        // creator. In FFA it is a distinct hostile entity.
        let unowned = spawn(&mut spawned, MODEL, 0, 0, 4.0);
        assert_eq!(
            cast(&mut spawned, &geometry, &query, 0, true, true)
                .unwrap()
                .entity,
            unowned
        );
        let physical = spawn(&mut spawned, PHYSICS, OTHER, 1, 2.0);
        assert_eq!(
            cast(&mut spawned, &geometry, &query, 0x100, false, false)
                .unwrap()
                .entity,
            physical
        );
        assert_eq!(
            cast(&mut spawned, &geometry, &query, 0x100, false, false)
                .unwrap()
                .model
                .receiver,
            13
        );
        assert!(cast(&mut spawned, &geometry, &query, 0x81, false, false).is_none());
    }

    /// A lowered barrier (Brigitte's `0EE4` rid33, a status of type 0) lets
    /// shots pass whose ray profile denies its filter bit, and the clients
    /// get that bit in component 26, both ways. A profile that denies
    /// nothing still meets it (the client's entity walk `0x7FF789B83200`).
    /// Type 1 (Sigma's recalled barrier) sets no bit.
    #[test]
    fn a_shot_passes_an_actor_with_a_type_0_status() {
        use crate::scene::{SHIELDED, filter_component};
        use lucy_wire::entity::Operation;

        let (mut spawned, geometry) = fixture();
        let entity = spawn(&mut spawned, MODEL, OTHER, 1, 8.0);
        let site = Site {
            entity,
            instance: 1,
            graph: 42,
            node: Some(33),
        };
        let met = |spawned: &mut SpawnedEntities, deny| {
            query_actors(
                spawned,
                &geometry,
                &request(),
                0,
                true,
                deny,
                false,
                resolve(OWNER),
                resolve,
            )
            .unwrap()
            .is_some()
        };
        let denied = crate::hitscan::DEFAULT_DENY_MASK;
        spawned.advance(1, vec![], [], &[]);
        assert!(spawned.take_health_updates().is_empty());
        let raised = filter_component(0x101_0000);
        let lowered = filter_component(0x101_0000 | SHIELDED);
        for (tick, status, word) in [
            (2, Some(0), Some(lowered)),
            (3, Some(0), None),
            (4, None, Some(raised)),
            (5, Some(1), None),
        ] {
            let mut actors = spawned.actors_mut();
            let actor = actors.find(|actor| actor.entity == entity).unwrap();
            assert!(actor.world.effects.set_status(site, status));
            drop(actors);
            assert_eq!(met(&mut spawned, denied), status != Some(0), "tick {tick}");
            assert!(met(&mut spawned, 0), "tick {tick}");
            spawned.advance(tick, vec![], [], &[]);
            let sent: Vec<_> = spawned
                .take_health_updates()
                .into_iter()
                .map(|update| (update.entity, update.operation))
                .collect();
            let expected: Vec<_> = word
                .map(|word| (entity, Some(Operation::Update(vec![word]))))
                .into_iter()
                .collect();
            assert_eq!(sent, expected, "tick {tick}");
        }
    }

    #[test]
    fn free_for_all_uses_owner_identity_not_shared_team_or_creator() {
        let own = ActorParty {
            entity: OWNER,
            team: 4,
        };
        let other = ActorParty {
            entity: OTHER,
            team: 4,
        };
        assert!(!own.hostile_to(Some(own), true));
        assert!(other.hostile_to(Some(own), true));
        assert!(other.hostile_to(None, true));
        assert!(
            !ActorParty { team: 0, ..other }.hostile_to(Some(ActorParty { team: 0, ..own }), false)
        );
        assert!(ActorParty { team: -1, ..other }.hostile_to(Some(own), false));
    }

    #[test]
    fn native_model_hits_use_the_canonical_point_pass_and_one_map_query() {
        let (mut spawned, geometry) = fixture();
        let entity = spawn(&mut spawned, MODEL, OTHER, 1, 8.0);
        let contact = cast(&mut spawned, &geometry, &request(), 0, true, false);
        let point = contact.map(|contact| (contact.model.distance, contact.entity));
        assert_eq!(point, Some((7.0, entity)));
        let ray = HitscanShot::along(
            [0.0; 3],
            [0.0, 0.0, 1.0],
            20.0,
            HitDefinition {
                physical: lucy_script::weapons::PhysicalImpact::NONE,
                knockback: None,
                amount: 40.0,
                critical: 3.0,
                loadout: Some(123),
                falloff: Some(lucy_script::weapons::DamageFalloff {
                    start: 0.0,
                    end: 14.0,
                    floor: 0.5,
                }),
                tags: [0x0d80_0000_0000_09a2].into_iter().collect(),
                allies: true,
                damage: true,
                filter: None,
                aura: None,
            },
            lucy_script::weapons::ActorRadii::default(),
            0.0,
        );
        let wall = |distance| crate::projectile_flight::WallHit {
            distance,
            point: [0.0, 0.0, distance],
            normal: [0.0, 0.0, -1.0],
            entity: 0,
            node: 0,
        };
        let mut queries = 0;
        let selected = ray
            .resolve(
                &[],
                point,
                |_| true,
                |origin, direction, reach, radius| {
                    queries += 1;
                    assert_eq!(origin, ray.origin);
                    assert_eq!(direction, ray.direction);
                    assert_eq!(reach, 20.0);
                    assert_eq!(radius, 0.0);
                    Ok(Some(wall(8.0)))
                },
            )
            .unwrap()
            .and_then(ShotContact::body)
            .unwrap();
        assert_eq!(queries, 1);
        assert_eq!(selected.entity, entity);
        assert_eq!(selected.damage, 30.0);
        assert!(!selected.critical);
        assert_eq!(selected.loadout, ray.hit.loadout);
        assert_eq!(selected.tags, ray.hit.tags);
        assert_eq!(selected.heal, 40.0);
        assert_eq!(
            ray.resolve(&[], point, |_| true, |_, _, _, _| Ok(Some(wall(7.0))))
                .unwrap(),
            Some(ShotContact::Body(selected.clone()))
        );
        assert_eq!(
            ray.resolve(&[], point, |_| true, |_, _, _, _| Ok(Some(wall(6.0))))
                .unwrap(),
            Some(ShotContact::Map(wall(6.0)))
        );
        assert_eq!(
            ray.resolve(&[], point, |_| true, |_, _, _, _| Ok(None))
                .unwrap(),
            Some(ShotContact::Body(selected))
        );
        let mut empty_queries = 0;
        assert!(
            ray.resolve(
                &[],
                None,
                |_| true,
                |_, _, _, _| {
                    empty_queries += 1;
                    Ok(None)
                }
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(empty_queries, 1);
    }

    #[test]
    fn actor_geometry_uses_the_solved_component1_translation_and_orientation() {
        let (mut spawned, _) = fixture();
        let geometry = SpawnGeometry::from_json(
            r#"{
            "0x0400000000000001":{
                "parts":[{"category":0,"kind":"sphere","mask":65535,
                    "material":0,"surface_flags":0,"center":[0,0,2],"radius":1}],
                "receiver":{"result_a":0,"result_b":7,"overrides":[]}
            }
        }"#,
        )
        .unwrap();
        let entity = spawned
            .spawn_contact(
                0,
                Site {
                    entity: OWNER,
                    instance: 1,
                    graph: 42,
                    node: None,
                },
                EntityCreation {
                    definition: MODEL,
                    owner: Some(OTHER),
                    position: Some([0.0, 0.0, 8.0]),
                    forward: Some([0.0, 0.0, -1.0]),
                    up: Some([0.0, 1.0, 0.0]),
                    ..EntityCreation::default()
                },
                0,
                1,
                OTHER,
            )
            .unwrap();
        let rotation = spawned
            .actors()
            .find(|actor| actor.entity == entity)
            .unwrap()
            .create
            .rotation;
        assert_eq!(rotation[0], 0.0);
        assert_eq!(rotation[1].abs().to_bits(), 1.0_f32.to_bits());
        assert_eq!(rotation[2], 0.0);
        assert_eq!(rotation[3].abs().to_bits(), 0x333B_BD2E);
        let hit = cast(
            &mut spawned,
            &geometry,
            &ModelQuery {
                radius: 0.5,
                ..request()
            },
            0,
            true,
            false,
        )
        .unwrap();
        assert_eq!(hit.entity, entity);
        // Wire half-turn retains w=4.3711388e-8. Inverse rotation yields
        // offset [16w,0,6], direction [-2w,0,-1]; radius=1.5. The exact
        // f64 sphere entry is 0x4012000000000023, not the ideal 4.5.
        assert_eq!(hit.model.distance.to_bits(), 0x4012_0000_0000_0023);
    }

    fn actor_vitals(spawned: &SpawnedEntities, entity: u32) -> &lucy_script::vitals::Vitals {
        &spawned
            .actors()
            .find(|actor| actor.entity == entity)
            .unwrap()
            .world
            .vitals
    }

    fn actor_variables(spawned: &SpawnedEntities, entity: u32) -> lucy_script::wire::Variables {
        spawned
            .entity_variables()
            .into_iter()
            .find(|(id, _)| *id == entity)
            .unwrap()
            .1
    }

    /// An actor's health changes as a body's: its taken modifiers scale
    /// them, its 0011 carries what its pools lost, a status of type 0 keeps
    /// it whole, and at zero it dies natively (BarrierHeroes.md §1): #478e
    /// turns on and its graph's switch removes it, as Reinhardt's `0096`
    /// rid0 does.
    #[test]
    fn actor_health_scales_and_the_actor_dies_at_zero_for_its_graph_to_retire() {
        let (mut spawned, _) = fixture();
        let entity = spawn(&mut spawned, 0x0400_0000_0000_0005, OTHER, 1, 8.0);
        let site = Site {
            entity,
            instance: 1,
            graph: 45,
            node: None,
        };
        let modifier = |kind, value, owner| CombatMod {
            kind,
            value,
            multiplies: true,
            required: Vec::new(),
            exempt: Vec::new(),
            added: Vec::new(),
            owner,
            credit: owner,
            identifier: Value::Null,
            capped: false,
            party: None,
        };
        {
            let actor = spawned
                .actors_mut()
                .find(|actor| actor.entity == entity)
                .unwrap();
            actor
                .world
                .vitals
                .add_pool(lucy_script::vitals::PoolKind::Health, 100.0, 100.0)
                .unwrap();
            actor
                .world
                .effects
                .combat_mod(site, Some(modifier(DAMAGE_TAKEN, 0.5, OTHER)));
        }
        let impact = |damage| Impact {
            knockback: None,
            entity,
            distance: 7.0,
            damage,
            critical: false,
            loadout: None,
            tags: DamageTags::NONE,
            heal: 10.0,
            pools: PoolKinds::ALL,
        };
        let source = Death {
            time: 0.0,
            frame: 1,
            killer: OWNER,
        };
        let mut notices = Vec::new();
        let dealt = modifier(DAMAGE_DEALT, 2.0, OWNER);
        let hit = |spawned: &mut SpawnedEntities, notices: &mut Vec<_>, damage| {
            let mut tags = DamageTags::NONE;
            let amount = combat_scale([&dealt], DAMAGE_DEALT, &mut tags, &[]).apply(damage);
            apply_actor_health(
                spawned,
                notices,
                &[],
                source,
                &impact(damage),
                false,
                amount,
                tags,
                None,
            );
        };
        // 50 dealt ×2, taken ×0.5: 50 of the 100.
        hit(&mut spawned, &mut notices, 50.0);
        assert_eq!(actor_vitals(&spawned, entity).total(), 50.0);
        assert_eq!(actor_vitals(&spawned, entity).death(), None);
        let variables = actor_variables(&spawned, entity);
        assert_eq!(variables[&253], Value::Float(50.0));
        assert_eq!(variables[&1732], Value::Float(50.0));
        assert_eq!(variables[&1737], Value::Float(100.0));
        assert_eq!(variables[&478], Value::Bool(false));
        assert_eq!(variables[&900], Value::Float(50.0));
        // Its contact after its damage, with the same amount.
        assert_eq!(variables[&901], Value::Float(50.0));
        // The taken modifier's part of the change: 100 → 50.
        assert_eq!(notices[0].target, OTHER);
        assert_eq!(notices[0].parameters[&0x74d], Value::Float(-50.0));
        apply_actor_health(
            &mut spawned,
            &mut notices,
            &[],
            source,
            &impact(0.0),
            true,
            10.0,
            DamageTags::NONE,
            None,
        );
        assert_eq!(actor_vitals(&spawned, entity).total(), 60.0);
        let set_status = |spawned: &mut SpawnedEntities, status| {
            spawned
                .actors_mut()
                .find(|actor| actor.entity == entity)
                .unwrap()
                .world
                .effects
                .set_status(site, status);
        };
        set_status(&mut spawned, Some(0));
        hit(&mut spawned, &mut notices, 20.0);
        assert_eq!(actor_vitals(&spawned, entity).total(), 60.0);
        assert_eq!(actor_variables(&spawned, entity)[&900], Value::Float(50.0));
        set_status(&mut spawned, None);
        // An Invincible state on itself (Sigma's recalled barrier, `1A2A`
        // rid77) keeps its pools whole: no 0011, its contact with what the
        // hit brought (30 ×2 ×0.5), and its modifier credits no one.
        spawned
            .actors_mut()
            .find(|actor| actor.entity == entity)
            .unwrap()
            .world
            .effects
            .set_invincible(site, Some(entity));
        let credited = notices.len();
        hit(&mut spawned, &mut notices, 30.0);
        assert_eq!(actor_vitals(&spawned, entity).total(), 60.0);
        let variables = actor_variables(&spawned, entity);
        assert_eq!(variables[&900], Value::Float(50.0));
        assert_eq!(variables[&901], Value::Float(30.0));
        assert_eq!(notices.len(), credited);
        spawned
            .actors_mut()
            .find(|actor| actor.entity == entity)
            .unwrap()
            .world
            .effects
            .set_invincible(site, None);
        // Another's graph holds it (the match's set): the same.
        let mut tags = DamageTags::NONE;
        let amount = combat_scale([&dealt], DAMAGE_DEALT, &mut tags, &[]).apply(10.0);
        apply_actor_health(
            &mut spawned,
            &mut notices,
            &[entity],
            source,
            &impact(10.0),
            false,
            amount,
            tags,
            None,
        );
        assert_eq!(actor_vitals(&spawned, entity).total(), 60.0);
        assert_eq!(actor_variables(&spawned, entity)[&901], Value::Float(10.0));
        // 500 ×2 ×0.5 takes the last 60: the actor dies, and its graph's
        // switch on #478e removes it at once.
        hit(&mut spawned, &mut notices, 500.0);
        assert!(!spawned.entities().contains(&entity));
        assert!(spawned.actors().all(|actor| actor.entity != entity));
    }

    /// An Unkillable state (`61FE0F01`, Brigitte's `0EE4` rid34) holds the
    /// actor at a total of 1: no death, #478e stays off, the actor stays
    /// for its graph, which tests `health == 1.0` (rid0) and regenerates it.
    #[test]
    fn an_unkillable_actor_stops_at_one_without_dying() {
        let (mut spawned, _) = fixture();
        let entity = spawn(&mut spawned, 0x0400_0000_0000_0006, OTHER, 1, 8.0);
        {
            let actor = spawned
                .actors_mut()
                .find(|actor| actor.entity == entity)
                .unwrap();
            assert_eq!(actor.world.effects.unkillable(), Some(0.0));
            actor
                .world
                .vitals
                .add_pool(lucy_script::vitals::PoolKind::Health, 100.0, 100.0)
                .unwrap();
        }
        let source = Death {
            time: 0.0,
            frame: 1,
            killer: OWNER,
        };
        let hit = |spawned: &mut SpawnedEntities, heal: bool, amount| {
            apply_actor_health(
                spawned,
                &mut Vec::new(),
                &[],
                source,
                &Impact {
                    knockback: None,
                    entity,
                    distance: 7.0,
                    damage: amount,
                    critical: false,
                    loadout: None,
                    tags: DamageTags::NONE,
                    heal: amount,
                    pools: PoolKinds::ALL,
                },
                heal,
                amount,
                DamageTags::NONE,
                None,
            );
        };
        hit(&mut spawned, false, 500.0);
        assert_eq!(actor_vitals(&spawned, entity).total(), 1.0);
        assert_eq!(actor_vitals(&spawned, entity).death(), None);
        let variables = actor_variables(&spawned, entity);
        assert_eq!(variables[&253], Value::Float(1.0));
        assert_eq!(variables[&478], Value::Bool(false));
        assert_eq!(variables[&900], Value::Float(99.0));
        // At the floor a hit takes nothing and sends no 0011.
        hit(&mut spawned, false, 10.0);
        assert_eq!(actor_vitals(&spawned, entity).total(), 1.0);
        assert_eq!(actor_variables(&spawned, entity)[&900], Value::Float(99.0));
        hit(&mut spawned, true, 40.0);
        assert_eq!(actor_vitals(&spawned, entity).total(), 41.0);
    }

    #[test]
    fn actor_taken_party_filters_use_the_real_shooter_from_the_lent_registry_candidates() {
        let (mut spawned, _) = fixture();
        let entity = spawn(&mut spawned, 0x0400_0000_0000_0004, OTHER, 1, 8.0);
        spawned
            .actors_mut()
            .find(|actor| actor.entity == entity)
            .unwrap()
            .world
            .vitals
            .add_pool(lucy_script::vitals::PoolKind::Health, 100.0, 100.0)
            .unwrap();
        let body = |entity, team| TargetCandidate {
            possession: lucy_script::expr::BodyPossession::same(Some(entity)),
            velocity: None,
            published_hero: None,
            filter: 0,
            eye_position: None,
            entity,
            team: Some(team),
            dead: false,
            controller: None,
            player: None,
            ai: false,
            ai_control: None,
            feet: [0.0; 3],
            height: 1.8,
            radius: 0.4,
            yaw: 0.0,
            tags: None,
            health: Some(lucy_script::vitals::Vitals::new(100.0, 0.0, 0.0).health_snapshot()),
            spawned: Vec::new(),
            movement_parent: None,
            hardpoints: None,
            transform: None,
            model_frames: None,
        };
        spawned.advance(0, vec![body(OWNER, 0), body(OTHER, 1)], [], &[]);
        let impact = Impact {
            knockback: None,
            entity,
            distance: 0.0,
            damage: 20.0,
            critical: false,
            loadout: None,
            tags: DamageTags::NONE,
            heal: 0.0,
            pools: PoolKinds::ALL,
        };
        let source = Death {
            time: 0.0,
            frame: 1,
            killer: OWNER,
        };
        let mut notices = Vec::new();
        apply_actor_health(
            &mut spawned,
            &mut notices,
            &[],
            source,
            &impact,
            false,
            20.0,
            impact.tags,
            None,
        );
        assert_eq!(
            spawned
                .actors()
                .find(|actor| actor.entity == entity)
                .unwrap()
                .world
                .vitals
                .total(),
            90.0
        );
        apply_actor_health(
            &mut spawned,
            &mut notices,
            &[],
            Death {
                killer: OTHER,
                ..source
            },
            &impact,
            false,
            20.0,
            impact.tags,
            None,
        );
        assert_eq!(
            spawned
                .actors()
                .find(|actor| actor.entity == entity)
                .unwrap()
                .world
                .vitals
                .total(),
            70.0
        );
    }
}
