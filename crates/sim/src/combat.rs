//! Match-authoritative damage, healing, deaths and respawn timing.
//!
//! The body scripts supply shot events. The match supplies the command and
//! pose at consumption, and owns identity-gated delivery. Hit selection,
//! damage, and respawn order follow ow174/game/combat.py: the targets are the
//! room's players' bodies, then the training bots (`Combat._targets`), and a
//! shooter's enemies are the targets of another team, or everyone else in a
//! free-for-all (`Combat._enemies`). A player's pools live in his body's
//! script, so a hit on a player is kept here as a [`PlayerHit`] for the match
//! to apply to that body (`Combat._damage`, `_died`).
//!
//! Client research (1.74): health is component 51; an op-2 update of a
//! pool's field changes the bar on every client that has the body. A body
//! whose health pools (type 0) add up to 0 with a maximum above 0 is dead
//! (0x7FF789ADBF00): the client then sets flag 0x2000 on its movement state
//! (0x7FF7896A4F9A) and the 3P animation takes the dead pose 004.015
//! (0x7FF789B24889); flag 0x2000 in the records does the same. A dead body's
//! statescript takes no presses (as the client's LogicalButton
//! 0x7FF78AAAC570). The game mode entity carries the client UI graph 0CB6,
//! whose client-only entries make the kill feed 0DEA and the notices 1FC0;
//! every full frame of that entity has to list 0CB6, or the client destroys
//! it. The kill feed line: the dead body's 01CF takes 003E.025 (killer 0012,
//! crit 0095, loadout 03E6, assists 03E7), pulses its ClientOnlyPulser st108,
//! and every client's 01CF sends 0765.025 to the mode entity's 0DEA. Targets
//! are rewound to the command's view time (0x7FF7894BEE40 / 0x7FF7894BEEC0).
//! A Training Bot retains its entity and pools across the revive requested
//! by its `0BA8` graph. Unverified (OW1 rule; the client has no damage code):
//! armour stops 5 per hit, at most half.

use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::Path,
    sync::Arc,
    time::Duration,
};

use crate::{
    bot_script::SeenRocket,
    bots::Bot,
    hitscan::{
        ActorTarget, HitscanShot, Impact, ShotContact, TargetHistory, TargetPose, TargetRelation,
        ViewFrame,
    },
    projectile_flight::{
        ContactKind, FlightEnd, FlightEvent, ProjectileActorEvent, ProjectileFlight,
    },
    projectiles::{
        FieldDeliver, FieldIds, FiredProjectile, ProjectileActorKey, ProjectileEvent, SeenIds,
        ShotKey,
    },
    replication::WorldDelivery,
    scene::{bot_controller_entity, bot_filter},
    scene_assets::PreparedScene,
    spawned::{ProjectileActorFlight, SpawnedEntities},
};
use lucy_content::{heroes::Eyes, stats::PlayerStats};
use lucy_core::guid::parse_guid;
use lucy_physics::static_ray::Vec3;
use lucy_script::{
    ai_definitions::AiControl,
    bot::{CONTACT, DAMAGE_AMOUNT, DAMAGE_DIRECTION, DAMAGE_SOURCE, DAMAGE_TAGS, DAMAGED, DIED},
    expr::BodyPossession,
    ultimate::Dealt,
    vitals::{Death, HealthScope, HealthSnapshot, PoolKinds, Vitals},
    vm::{
        ASSIST_DEFENSIVE, ASSIST_OFFENSIVE, AssistLink, AuraChange, BodyEffects, BodyVelocity,
        CombatMod, DAMAGE_DEALT, DAMAGE_TAKEN, GameMessage, HEALING_DEALT, HEALING_TAKEN,
        HEALTH_PACK, Hardpoints, HealthChange, SeenBody, ShotEvent, TargetCandidate, TrackedStat,
        combat_scale,
    },
    weapons::{
        ActorRadii, DamageTags, HitDefinition, HitFilterPath, ProjectileBallistics,
        ProjectileImpactSpawn,
    },
    wire::{Value, Variables},
};
use lucy_wire::{
    combat_messages::CombatNotice,
    commands::Command,
    entity::{EntityUpdate, GAME_MODE_ENTITY, Operation},
};

mod actors;

/// Stand-in respawn wait in a mode whose graph sends no respawn time
/// (combat.py `RESPAWN`), for a body no mode body script counts the respawn
/// of (`crate::replication::WorldDelivery::respawn_due`); [`RespawnTimes`]
/// holds the time of every mode whose graph sends one.
pub const RESPAWN: Duration = Duration::from_secs(10);
/// Between respawn attempts while every body id of the player is still
/// reserved (combat.py `RESPAWN_RETRY`).
pub const RESPAWN_RETRY: Duration = Duration::from_millis(250);
/// The movement-state flag of a dead body: the 3P animation's dead pose
/// (combat.py `DEAD`).
pub const DEAD: u32 = 0x2000;
/// 003E.025's parameters, by the low 16 bits of their 026 identifiers
/// (01CF rid4, 0C18 rid6; combat.py `KILLER`, `CRIT`, `LOADOUT`, `ASSISTS`).
/// The tags go under 003D, [`DAMAGE_TAGS`], as in the damage message.
const KILLER: u32 = 0x0012;
/// 00BD, the body credited with the kill (01CF #40): its client lights the
/// kill feed line up (rid55 `03EE`: the local view is #392 or #40).
const CREDITED: u32 = 0x00bd;
const CRIT: u32 = 0x0095;
const LOADOUT: u32 = 0x03e6;
const ASSISTS: u32 = 0x03e7;

/// `003E`'s death camera parameters, which only the death layer `01CB`
/// (rid5) reads: the killer's controller `07A9` (#21709), whether the
/// death takes a set camera `0234` (#4608e; `01D8`'s Play of the Game
/// scoring skips such a death), that camera's point `0233` (#4609) and
/// whether it frames the body instead `0232` (#4610)
/// ([`DeathCamera`]).
const KILLER_CONTROLLER: u32 = 0x07a9;
const SET_CAMERA: u32 = 0x0234;
const SET_CAMERA_POINT: u32 = 0x0233;
const SET_CAMERA_ON_BODY: u32 = 0x0232;

/// What a player's body's death layer `01CB` needs of its death besides
/// the kill feed's fields (`refs/reports/DeathCam.md`, "Day (2026-11-19),
/// DayDeathParams").
///
/// - `07A9` is the possessor of the killing body (its controller; an AI
///   hero's AI entity), as the graphs that set #21709 themselves read it
///   (`STU_F7262B36(#40)`: `0C72`, `0B99`, `0EE1`) and as the client's
///   `STU_00707E1E` takes it (it reads the entity's component 44, which
///   only a possessor has). `01CB` frames that controller's possessed body
///   when the killer's body is gone (#21711, client-only st115/st120/st123)
///   and tells it of the kill (rid224 `17D9` to `STU_0AC15F78(#21709)`).
///   A self-kill (an environment kill too) names the body's own. 0: the
///   world lists no such body.
/// - `0234` false: no graph and no client code sends `003E` (`owsearch`:
///   no use of `003E.025` or of the four parameter GUIDs), so which deaths
///   retail gave the set camera (`01CB` st13: st14 at the body + 1 m, or
///   st30 20 m above `0233`) is unknown; a kill and a self-kill take
///   `01CB`'s own cameras (st36 at the killer, st14/st25 at the body).
/// - `0233` the body's position at the death [assumption: the point st30
///   looks down at], and `0232` false; both unread while `0234` is false.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeathCamera {
    pub killer_controller: u32,
    pub position: Vec3,
}

impl DeathCamera {
    fn parameters(self) -> [(u32, Value); 4] {
        [
            (KILLER_CONTROLLER, Value::Entity(self.killer_controller)),
            (SET_CAMERA, Value::Bool(false)),
            (SET_CAMERA_POINT, Value::Vector(self.position)),
            (SET_CAMERA_ON_BODY, Value::Bool(false)),
        ]
    }
}

/// Each mode's respawn time for heroes (combat.py `respawn_seconds`): the
/// seconds its mode graph sends the player in 06FD.025, derived into
/// `game_respawns_174.json` (0F4A and 0EC2 send 10, the Practice Range's
/// 13C0 sends 3). Every body takes them in `06FD` for its `0C8E`, which
/// counts the respawn; only the stand-ins wait them out in Rust: the
/// Training Bots, and bodies without a counting `0C8E`.
#[derive(Debug, Default)]
pub struct RespawnTimes(HashMap<u64, Duration>);

impl RespawnTimes {
    pub fn load(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::from_json(&fs::read_to_string(path)?)
    }

    pub fn from_json(text: &str) -> io::Result<Self> {
        let raw: HashMap<String, f64> = serde_json::from_str(text).map_err(invalid)?;
        raw.into_iter()
            .map(|(mode, seconds)| {
                let mode = parse_guid(&mode).ok_or_else(|| invalid("bad respawn mode GUID"))?;
                let seconds = Duration::try_from_secs_f64(seconds).map_err(invalid)?;
                Ok((mode, seconds))
            })
            .collect::<io::Result<_>>()
            .map(Self)
    }

    /// The mode's time, or [`RESPAWN`] when its graph sends none.
    pub fn for_mode(&self, mode: u64) -> Duration {
        self.sent(mode).unwrap_or(RESPAWN)
    }

    /// The time the mode's graph sends in 06FD.025, if it sends one.
    pub fn sent(&self, mode: u64) -> Option<Duration> {
        self.0.get(&mode).copied()
    }
}

/// What a player's body script needs of the scene besides its graphs: its
/// eyes.
#[derive(Clone, Debug)]
pub struct BodyCombat {
    pub eyes: Eyes,
    /// The body's live gameplay pose source; None: the rest store.
    pub pose: Option<Arc<crate::model_pose::body::PoseSource>>,
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// The "died" message a dead body's script takes (combat.py
/// `_death_parameters`): the killer, the body credited with the kill,
/// whether the blow was critical, its loadout, its damage tags and the
/// assists: the bodies of the players who earned an assist on the kill
/// ([`kill_credit`]). The dead body's `01CF` (a bot's `0C18`) shares #392,
/// #40, #510, #1821, #9300 and #9296 with every client, whose client-only
/// plug posts the kill feed line (`0765.025`) from them: killer `03E9`, icon
/// `03EB` (the loadout), headshot `03EF` (crit), assists `03EC` (`0DEA`
/// rid50 draws each one's hero icon; `01CF` rid55 sends none in a
/// free-for-all, team 4) and `08AF` (the tags hold `4FFB`). Python and
/// upstream sent neither 00BD nor 003D, and no assists. Assumption: the
/// credited body is the killer itself (no turret or pet kills anyone
/// here). Unsent and unknown: 006B, 0142 and 03E8 (`03ED`, 0DEA #9297).
/// A player's body's message carries its death layer's parameters too
/// (`camera`, [`DeathCamera`]); a bot's `0C18` reads none of them.
pub fn death_message(
    killer: u32,
    critical: bool,
    loadout: Option<u64>,
    tags: DamageTags,
    assists: &[u32],
    camera: Option<DeathCamera>,
) -> (u64, Variables) {
    let mut parameters = Variables::from([
        (KILLER, Value::Entity(killer)),
        (CREDITED, Value::Entity(killer)),
        (DAMAGE_TAGS, tags.to_value()),
        (CRIT, Value::Bool(critical)),
        (LOADOUT, loadout.map_or(Value::Null, Value::Asset)),
        (
            ASSISTS,
            Value::Array(assists.iter().copied().map(Value::Entity).collect()),
        ),
    ]);
    parameters.extend(camera.into_iter().flat_map(DeathCamera::parameters));
    (DIED, parameters)
}

/// The damage message (`0011.025`, [`DAMAGED`]) a body's script takes for a
/// hit: the damage's tags, who dealt it, how much and the way it travels
/// ([`damage_direction`]). Neither Python nor upstream sends it; no graph
/// does either, so the server does, as for the death message. The
/// Training Bot's flinch and pain graphs take it (`0E8C`, `0C17`), and
/// every hero body's: its pain line (`01CA` or `14B1`, after `004B` rid 63
/// rates the hurt as #10417e), its hit flinch and knockback (`02C5`) and
/// its "recently hurt" flag (`01CF` rid 171). The clients see what the
/// graphs keep of it in their shared variables: the attacker (`01CF`
/// #392), the way (`02C5` #1018), the amount (`08B6` #476) and the tags
/// (`1688` #510). A killing hit's goes before the death message, with the
/// kill's fields ([`hit_messages`]). Assumption: the amount is the damage
/// dealt.
pub fn damage_message(
    source: u32,
    dealt: f64,
    tags: DamageTags,
    direction: Option<Vec3>,
) -> (u64, Variables) {
    (
        DAMAGED,
        Variables::from([
            (DAMAGE_TAGS, tags.to_value()),
            (DAMAGE_SOURCE, Value::Entity(source)),
            (DAMAGE_AMOUNT, Value::Float(dealt)),
            (
                DAMAGE_DIRECTION,
                direction.map_or(Value::Null, Value::Vector),
            ),
        ]),
    )
}

/// The contact message (`00C8.025`, [`CONTACT`]) a body's or actor's
/// script takes for a damaging hit, whether its pools took any or an
/// Invincible state (`STU_D07EBF01`) kept them whole: [`damage_message`]'s
/// parameters, with `amount` the damage the hit brought (after the
/// body's damage-taken modifiers, before its pools: assumption). Zarya's
/// barrier aura `025D` forwards that amount to her barrier.
pub fn contact_message(
    source: u32,
    amount: f64,
    tags: DamageTags,
    direction: Option<Vec3>,
) -> (u64, Variables) {
    let (_, parameters) = damage_message(source, amount, tags, direction);
    (CONTACT, parameters)
}

/// The messages a player's body takes for `hit`, with `tags` (the hit's,
/// plus any its damage modifiers added, `vm/statuses.rs`), which brought
/// `taken` and dealt `dealt` and, for a killing hit, the assisters' bodies
/// (`kill`; none: the body lives; [`WorldDelivery::send_hit_messages`]), in
/// order: its damage message ([`damage_message`]), its contact message
/// ([`contact_message`]), then for a killing hit its death
/// message ([`death_message`], with the death layer's `camera`). A
/// killing hit's damage message also carries the kill's fields (the
/// credited body `00BD`, crit `0095`, loadout `03E6`, assists `03E7`), as
/// retail's damage event does: Echo's `1544` rid54 reads them from
/// `0011.025` alone, not `003E.025`, and posts the kill feed line
/// (`0765.025`) from them when a native flag (#33688e, no graph writes
/// it) marks the blow as lethal (`refs/reports/PlayerHurt.md`, "Killing
/// hit").
pub fn hit_messages(
    hit: &PlayerHit,
    tags: DamageTags,
    (taken, dealt): (f64, f64),
    kill: Option<&[u32]>,
    camera: Option<DeathCamera>,
) -> Vec<(u64, Variables)> {
    let source = hit.shooter.source;
    let death = |tags, camera| {
        kill.map(|assists| death_message(source, hit.critical, hit.loadout, tags, assists, camera))
    };
    let (message, mut parameters) = damage_message(source, dealt, tags, hit.direction);
    parameters.extend(death(tags, None).into_iter().flat_map(|(_, kill)| kill));
    let mut messages = vec![
        (message, parameters),
        contact_message(source, taken, tags, hit.direction),
    ];
    messages.extend(death(tags, camera));
    messages
}

/// The way a hit from `from` to `to` travels, as a unit vector; none when
/// the two points meet. Assumption: the damage message's direction runs
/// from the attacker to the body (`0E8C` and `02C5` turn it against the
/// body's facing for the flinch).
pub fn damage_direction(from: Vec3, to: Vec3) -> Option<Vec3> {
    let offset: Vec3 = std::array::from_fn(|axis| to[axis] - from[axis]);
    let length = offset.iter().map(|part| part * part).sum::<f64>().sqrt();
    (length > f64::EPSILON).then(|| offset.map(|part| part / length))
}

/// Who fired: a player's body or a bot entity, and his team (combat.py
/// `_source_entity` and the shooter's `team`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Shooter {
    pub source: u32,
    /// Owning controller captured when the source acts; never inferred
    /// from its body ID. A player names its participant, a training bot its
    /// stand-in AI controller, and an environmental source names none.
    pub owner: Option<u32>,
    pub team: u8,
    pub bot: bool,
}

/// The source identity shared by all direct-hit pellets of one authored shot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DirectHitKey {
    pub source: u32,
    pub instance: u16,
    pub raw_state: u16,
    pub activation: u16,
    pub activation_ms: u64,
    pub frame: u32,
    pub ordinal: u32,
}

/// [INFERENCE: retail server policy is not in the client.] Deliver the
/// authored direct force once per victim per volley, independently of every
/// pellet's damage. Do not interpret ModifyHealth byte 113 as a mover mode.
pub struct DirectHitVolley {
    pub key: DirectHitKey,
    victims: std::sync::Mutex<Vec<u32>>,
}

impl DirectHitVolley {
    pub fn new(shot: ShotEvent) -> Arc<Self> {
        Arc::new(Self {
            key: DirectHitKey {
                source: shot.entity,
                instance: shot.instance,
                raw_state: shot.raw_state,
                activation: shot.activation,
                activation_ms: shot.activation_ms,
                frame: shot.frame,
                ordinal: shot.ordinal,
            },
            victims: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn claim(&self, body: u32) -> bool {
        let mut victims = self.victims.lock().expect("direct hit volley lock");
        if victims.contains(&body) {
            return false;
        }
        victims.push(body);
        true
    }
}

/// Apply the proven native directional cap, then victim mover mod 26, and
/// submit an additive velocity element through the mover's normal queue.
pub(crate) fn queue_hit_force(
    mover: &mut lucy_physics::mover::Mover,
    push: Vec3,
    speed_cap: f64,
) -> bool {
    use lucy_physics::mover::modifiers::{VectorOperation, VelocityElement};
    let push = lucy_script::weapons::DirectHitForce::cap(push, mover.pose().velocity, speed_cap)
        .map(|part| part * mover.knockback_scale());
    if push == [0.0; 3] || !push.iter().all(|part| part.is_finite()) {
        return false;
    }
    mover.act_on_velocity(VelocityElement::Vector {
        channel: 1,
        operation: VectorOperation::Add,
        value: push,
        priority: 0.0,
    });
    true
}

fn direct_force_line(pose: &TargetPose, origin: Vec3) -> (Vec3, f64) {
    // C7D716..C7D72C retains centre distance for the rings; the later
    // segment-direction adjustment does not replace it (C7D87C).
    let centre = [pose.feet[0], pose.feet[1] + pose.height * 0.5, pose.feet[2]];
    let centre_line: Vec3 = std::array::from_fn(|axis| centre[axis] - origin[axis]);
    let distance = centre_line
        .iter()
        .map(|part| part * part)
        .sum::<f64>()
        .sqrt();
    // C7D843 lifts the closest upright-segment point by B C2A2E4, f32 .2.
    let point = [
        pose.feet[0],
        origin[1].clamp(pose.feet[1] + pose.height / 3.0, pose.feet[1] + pose.height)
            + f64::from(0.2_f32),
        pose.feet[2],
    ];
    let line: Vec3 = std::array::from_fn(|axis| point[axis] - origin[axis]);
    let length = line.iter().map(|part| part * part).sum::<f64>().sqrt();
    let unit = if length > 0.0 {
        line.map(|part| part / length)
    } else {
        [0.0; 3]
    };
    (unit, (distance - pose.radius).max(0.0))
}

#[derive(Clone)]
pub struct PosedHitscan {
    pub shot: Option<ShotEvent>,
    pub source: u32,
    pub origin: [f64; 3],
    pub command: Command,
    /// The command's aim, turned by the volley's spread when it has one
    /// (`weapon_spread::shot_direction`).
    pub direction: [f64; 3],
    pub shot_frame: u32,
    pub reach: f64,
    pub hit: HitDefinition,
    pub actor_radii: ActorRadii,
    pub map_radius: f64,
    /// The volley's ray profile (`lucy_script::weapons::ray_profile`).
    pub ray_profile: Option<u64>,
    pub direct_volley: Option<std::sync::Arc<DirectHitVolley>>,
}

pub enum PosedShot {
    Hitscan(PosedHitscan),
    /// Boxed: by far the largest.
    Projectile(Box<PosedProjectile>),
    /// A health change the body's graphs made (a ModifyHealth state, as
    /// quick melee's `0043` st4): [`Combat::modify_health`].
    Health(HealthChange),
}

pub struct PosedProjectile {
    pub shot: ShotEvent,
    pub ballistics: ProjectileBallistics,
    pub origin: [f64; 3],
    pub direction: [f64; 3],
    /// Whether the owner's client shoots it under its body's lease, so the
    /// server confirms and releases it (projectiles.py `fired`: a predicted
    /// volley with a lease id); else only its damage flies (combat.py
    /// `_shoot`: a `Rocket` without a shot).
    pub leased: bool,
    /// A networked volley the owner's client doesn't shoot itself
    /// (`m_45271E8C` 0: Biotic Grenade `0B97` st0, Steel Trap `09BA` pos7):
    /// the server flies every physical index and sends one complete volley
    /// to every client, its shooter's included (`projectiles::ServerCopies`).
    /// A bot's rockets use their own delivery path.
    pub server_shown: bool,
    /// The entity it leaves where it lands (`m_49CBA3BC`: the Biotic Field
    /// 03DC, Torbjörn's turret), as its firing state evaluated it. The
    /// flight's own definition is another entity.
    pub spawn: Option<Arc<ProjectileImpactSpawn>>,
    /// It leaves the Biotic Field (the spawn is `03DC`; its own shot
    /// keeps the field until the field's graph ends it).
    pub field: bool,
    /// The shooter's feet when it fired (projectiles.py `Shot.where`).
    pub feet: [f64; 3],
    /// The volley state's count of volleys, as the other clients' shot
    /// record names it (projectiles.py `_show_others`: `state.volleys`).
    pub volleys: u8,
    /// The projectiles a shot of the volley fires (`m_numProjectilesPerShot`):
    /// a leased one's owner client shot each under its own id, and each is
    /// confirmed and released.
    pub projectiles: u8,
    /// One real direction per authored projectile index: a ring/fan layout
    /// when present, otherwise the volley's already-evaluated spread cone.
    /// A bot's legacy NPC path still flies along `direction` alone.
    pub pellets: Vec<[f64; 3]>,
    /// The launch's lift (`lucy_script::weapons::launch_lift`): the server's
    /// flights leave along `direction` and `pellets` lifted by it
    /// (`weapon_spread::lifted`); a shot record names them unlifted, as the
    /// client lifts a record's direction itself (its remote launch
    /// `0x7FF789A50D40` builds it with the same `0x7FF789C6EBA0`).
    pub lift: f64,
    /// The predicted parent's entity id and native expiry child volley.
    /// Its seed uses the parent projectile id, not the body's shot seed.
    pub expiry_volley: Option<(u32, Box<lucy_script::weapons::ExpiryVolley>)>,
}

#[derive(Clone, Copy)]
pub struct ShotContext {
    pub quanta: u32,
    pub tick: u32,
    pub now: Duration,
}

/// A training bot's death (combat.py `_bot_died`): the match runs its death
/// script with these.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotDeath {
    pub bot: u32,
    pub killer: u32,
    pub critical: bool,
    pub loadout: Option<u64>,
    /// The killing hit's damage tags.
    pub tags: DamageTags,
    /// What the killing hit brought, for its contact message (`00C8.025`).
    pub taken: f64,
    /// What the killing hit dealt, for its damage message (`0011.025`).
    pub dealt: f64,
    pub tick: u32,
}

/// A hit a training bot took and survived: its script's damage message
/// (`0011.025`, [`lucy_script::bot::DAMAGED`]) carries these.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotDamage {
    /// Who dealt it.
    pub source: u32,
    /// What its pools took (0: none, its script takes the contact alone).
    pub dealt: f64,
    /// What the hit brought, for its contact message (`00C8.025`).
    pub taken: f64,
    pub tags: DamageTags,
    /// The world tick of the hit.
    pub tick: u32,
}

pub struct BotHit {
    /// The body that dealt it (its shooter's at the shot), whose ultimate it
    /// charges if he still has it (`WorldDelivery::dealt`).
    pub dealer: u32,
    pub notices: [Option<CombatNotice>; 2],
    pub health: EntityUpdate,
    pub bot: u32,
    /// The bot's pools added up after the hit.
    pub remaining: f64,
    pub death: Option<BotDeath>,
    /// The damage of a hit it survived; none for a heal or a kill.
    pub damage: Option<BotDamage>,
    /// What a heal gave the bot, for the healer's Healing Done and his
    /// ultimate; 0 for a damaging hit.
    pub healed: f64,
    /// The health change's tags (the hit's, or the heal's), for the
    /// shooter's damage dealt or healing done (`lucy_script::ultimate`).
    pub tags: DamageTags,
    /// The health change's source besides the shooter
    /// ([`HealthChange::source`]: a Biotic Orb), which takes the damage
    /// dealt or healing done too.
    pub source: Option<u32>,
}

/// What the environment deals a body it kills: more than any hero's pools
/// (the kill volumes of other maps deal 9000 or 9999,
/// `STUECDamageAreaInstanceData`).
pub const ENVIRONMENT_DAMAGE: f64 = 9999.0;

/// A hit on a player's body, for the match to apply to his body's pools
/// (combat.py `_damage` for a human victim).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerHit {
    pub body: u32,
    pub shooter: Shooter,
    pub amount: f64,
    /// Critical as the death message carries it (a head hit of a weapon with
    /// a critical multiplier).
    pub critical: bool,
    pub loadout: Option<u64>,
    /// The 25001 frame: the shot's frame, or the world tick of a flight.
    pub frame: u32,
    /// The world tick of the death if this kills; None: the match's tick.
    pub world_tick: Option<u32>,
    /// An ally's heal of `amount` (combat.py `_heal`), not damage.
    pub heal: bool,
    /// The pools a heal fills.
    pub pools: PoolKinds,
    /// The health change's damage tags, for the body's damage message
    /// ([`damage_message`]).
    pub tags: DamageTags,
    /// The way the damage travels, for the damage message: from the
    /// shooter's feet to the body's, as the match last placed them, or from
    /// his own explosion to his body; none when that isn't known.
    pub direction: Option<Vec3>,
    /// The environment's kill ([`Combat::environment_kill`]): the match
    /// credits it to whoever last knocked the body ([`KnockCredit`]).
    pub environment: bool,
    /// Where the damage came from, for the victim's damage direction arc
    /// (25000, [`CombatNotice::Hurt`]): another's feet as the match last
    /// placed them; none for his own explosion (assumption: one's own
    /// blow shows no arc) and when that isn't known.
    pub from: Option<Vec3>,
    /// The health change's source besides the shooter
    /// ([`HealthChange::source`]: a Biotic Orb), which takes the damage
    /// dealt or healing done too.
    pub source: Option<u32>,
    /// A health pack's heal (the change of `0046` st0, [`HEALTH_PACK`]):
    /// the Workshop's Event Was Health Pack.
    pub health_pack: bool,
    /// A kill, which an Invincible state doesn't stop: the environment's
    /// ([`Combat::environment_kill`]) or a graph's ([`HealthChange::kill`],
    /// the Workshop's Kill). C32S2 sets Invincible on its players for
    /// 99999 s and still kills them with Kill (its spectate chord) and by
    /// their falls.
    pub kill: bool,
}

/// A graph, direct hit or explosion's push on another player's body
/// ([`Combat::take_player_pushes`]), delivered to the victim's mover by
/// [`WorldDelivery::knock`] or [`WorldDelivery::knock_force`]. Owner
/// corrections carry pushes his own client does not predict.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerPush {
    pub body: u32,
    /// Requested metres a second, before an optional cap and victim scale.
    pub push: Vec3,
    /// Whose push it was: the knock an environment kill credits
    /// ([`KnockCredit`]).
    pub by: Shooter,
    /// The ability that pushed (the Workshop's Event Ability).
    pub loadout: Option<u64>,
    /// A direct ModifyHealth's cap. None retains the uncapped graph/explosion path.
    pub speed_cap: Option<f64>,
}

/// What a hit or a push did between the room's players
/// ([`apply_player_hits`], [`apply_player_pushes`]), for the Workshop's
/// player events (`crate::workshop::WorkshopRun::player_events`). Each
/// player is his entity ([`CombatPlayer::entity`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlayerEvent {
    /// `dealt` damage to `victim`'s body. `attacker`: the player whose hit
    /// it was, the one an environment kill is credited to
    /// ([`KnockCredit`]), or the victim himself for his own blow and a fall
    /// nobody knocked him into ([`Combat::environment_kill`]); none for a
    /// bot's or a placeable's. `direction`: [`PlayerHit::direction`].
    /// `loadout`: the ability that dealt it ([`PlayerHit::loadout`]), for
    /// the Workshop's Event Ability.
    Damage {
        attacker: Option<u32>,
        victim: u32,
        dealt: f64,
        critical: bool,
        environment: bool,
        direction: Option<Vec3>,
        killed: bool,
        loadout: Option<u64>,
    },
    /// `victim`'s death counts as `player`'s elimination: his final blow,
    /// or his share of the kill ([`kill_credit`]).
    Elimination {
        player: u32,
        victim: u32,
        final_blow: bool,
    },
    /// `healee`'s pools took `healed` (above 0) of a heal. `healer`: the
    /// player whose heal it was; none for a bot's or a placeable's (a
    /// health pack's, `health_pack`). `loadout`: the healing ability.
    Heal {
        healer: Option<u32>,
        healee: u32,
        healed: f64,
        health_pack: bool,
        loadout: Option<u64>,
    },
    /// `attacker`'s explosion pushed `victim`'s body by `push` (metres a
    /// second), with the ability `loadout`.
    Knockback {
        attacker: u32,
        victim: u32,
        push: Vec3,
        loadout: Option<u64>,
    },
}

/// A player's body as a target this tick.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerTarget {
    pub body: u32,
    /// Owning participant controller, independent of an AI possessor.
    pub owner: u32,
    pub possession: BodyPossession,
    /// Explicit live birth publication; outer None is unproven metadata.
    pub published_hero: Option<Option<u64>>,
    /// Authoritative full component26 word, including native actor base bits.
    pub filter: u64,
    pub movement_parent: Option<u32>,
    pub team: u8,
    pub pose: TargetPose,
    /// The body runtime's canonical eye point; no capsule/hero fallback.
    pub eye_position: Option<[f64; 3]>,
    /// Native component28 velocity for entity-relative graph queries.
    pub velocity: Option<BodyVelocity>,
    pub dead: bool,
    /// Immutable values from the body's authoritative pools, retaining each
    /// native scope and kind. None: unknown.
    pub health: Option<HealthSnapshot>,
    /// Its body definition's target tags, if the data gives them
    /// ([`PreparedScene::body_tags`]).
    pub tags: Option<Arc<BTreeSet<u64>>>,
    /// Its body definition's model hardpoints, if the data gives them
    /// ([`PreparedScene::body_hardpoints`]).
    pub hardpoints: Option<Arc<Hardpoints>>,
    pub model_frames: Option<Arc<lucy_script::expr::ModelFrames>>,
    /// An AI hero's AI entity, which possesses the body; none for a
    /// human's.
    pub ai: Option<AiControl>,
    /// The modifiers of the damage and healing the body deals that its
    /// graphs hold now (`lucy_script::vm::statuses`: Nano Boost's
    /// `0B9F` st19), for its hits.
    pub dealt: Vec<CombatMod>,
}

impl PlayerTarget {
    /// Its pools are below their maximum, as a statescript expression
    /// compares them ([`Vitals::hurt`]).
    pub fn hurt(&self) -> bool {
        self.health.as_ref().is_some_and(|health| {
            health.amount(HealthScope::All, None, false)
                < health.amount(HealthScope::All, None, true) - lucy_script::expr::EPSILON
        })
    }
}

struct Target {
    vitals: lucy_script::vitals::SharedVitals,
    history: TargetHistory,
}

impl Target {
    fn new(vitals: lucy_script::vitals::SharedVitals) -> Self {
        Self {
            vitals,
            history: TargetHistory::new(None),
        }
    }
}

/// A player's current body and where it was (combat.py `history`, with the
/// replacement tick of `record_replacement`).
struct PlayerSlot {
    target: PlayerTarget,
    history: TargetHistory,
}

/// Where a player's client showed the bodies (`TrackTargets` `m_1C2A9945`,
/// `lucy_script::vm::World::seen_bodies`): rewound to a command's view
/// by the history the server's shots rewind with ([`TargetHistory::at`]).
/// Assumption: a search sees them at the view of the command its script
/// runs, as that command's shots do (the client's view time for a search,
/// `0x7FF789CBB340`/`0x7FF789CC1AA0`, was not read past the player
/// lookup).
pub struct TargetRewind<'a> {
    combat: &'a Combat,
    scene: &'a PreparedScene,
    quanta: u32,
}

impl TargetRewind<'_> {
    /// Each body [`Combat::target_candidates`] lists, where `command`'s
    /// view had it, into `seen`; one that did not exist then is left out.
    pub fn seen(&self, command: &Command, seen: &mut Vec<SeenBody>) {
        let view = ViewFrame::from_command(command, self.quanta);
        let place = |entity, pose: TargetPose| SeenBody {
            entity,
            feet: pose.feet,
            height: pose.height,
            radius: pose.radius,
            yaw: pose.yaw,
        };
        seen.clear();
        seen.extend(self.combat.players.iter().filter_map(|slot| {
            let pose = slot.history.at(view, slot.target.pose.clone())?;
            Some(place(slot.target.body, pose))
        }));
        let bots = self.scene.bots().iter().zip(&self.combat.targets);
        seen.extend(bots.filter_map(|(bot, target)| {
            let pose = target.history.at(view, self.scene.bot_target(bot))?;
            Some(place(bot.entity, pose))
        }));
    }
}

/// A bot's projectile in flight (combat.py `Rocket` with `last_tick`).
struct BotRocket {
    id: u64,
    shooter: Shooter,
    flight: ProjectileFlight,
}

/// One slot per map spawner, independent of the network ID of the current bot.
pub struct Combat {
    targets: Vec<Target>,
    players: Vec<PlayerSlot>,
    rockets: Vec<BotRocket>,
    player_hits: Vec<PlayerHit>,
    player_pushes: Vec<PlayerPush>,
    /// The ids of the projectiles the other clients see and of the Biotic
    /// Fields (projectiles.py `Projectiles.next_seen`, `next_field`).
    seen_ids: SeenIds,
    field_ids: FieldIds,
    /// The Biotic Fields and the server projectiles whose entity starts
    /// graphs (the Biotic Orbs) the room runs on their graphs.
    spawned: SpawnedEntities,
    /// The last bot rocket's id, and the ids of those that landed since
    /// the match last looked.
    next_rocket: u64,
    landed: Vec<u64>,
    /// Physical facts wait until the canonical actor admission below.
    projectile_events: Vec<ProjectileActorEvent>,
    /// The auras the hits put on bodies since the match last looked.
    auras: Vec<AuraHit>,
    /// The stats the room counted natively since the match last looked
    /// ([`Self::take_tracked_stats`]).
    counted: Vec<TrackedStat>,
    /// The notices of the changes the shooters' dealt modifiers and the
    /// bots' taken ones made since the match last looked
    /// ([`Self::take_messages`]).
    modified: Vec<GameMessage>,
    /// The entities the match's Invincible states hold this tick
    /// ([`Self::set_invincible`]).
    invincible: Arc<[u32]>,
}

/// An aura a hit put on a body ([`Combat::take_auras`]): the match puts it
/// on the body's script (`vm/auras.rs` in `lucy_script`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AuraHit {
    pub body: u32,
    /// The aura (`053` GUID).
    pub aura: u64,
    pub instigator: u32,
}

impl Combat {
    pub fn new(scene: &PreparedScene) -> Self {
        Self {
            targets: scene
                .bots()
                .iter()
                .map(|bot| Target::new(Arc::clone(&bot.vitals)))
                .collect(),
            players: Vec::new(),
            rockets: Vec::new(),
            player_hits: Vec::new(),
            player_pushes: Vec::new(),
            seen_ids: SeenIds::new(),
            field_ids: FieldIds::default(),
            spawned: SpawnedEntities::new(
                scene.shared_graphs(),
                Arc::clone(scene.spawn_geometry()),
                scene.map().mode_guid,
                scene.map().ruleset,
                scene.mode_random(),
                Some(scene.map_rays()),
            )
            .with_unknowns(scene.player_unknowns()),
            next_rocket: 0,
            landed: Vec::new(),
            projectile_events: Vec::new(),
            auras: Vec::new(),
            counted: Vec::new(),
            modified: Vec::new(),
            invincible: Arc::new([]),
        }
    }

    /// Keep where every body was this tick (combat.py `update`'s history):
    /// the players' current bodies, a new body with a history of its own
    /// that refuses shots aimed before it existed, and the live bots.
    pub fn record_poses(&mut self, scene: &PreparedScene, players: &[PlayerTarget], tick: u32) {
        let mut previous = std::mem::take(&mut self.players);
        self.players = players
            .iter()
            .map(|target| {
                let mut history = previous
                    .iter()
                    .position(|slot| slot.target.body == target.body)
                    .map_or_else(
                        || TargetHistory::new(Some(tick)),
                        |index| previous.swap_remove(index).history,
                    );
                history.record(tick, target.pose.clone());
                PlayerSlot {
                    target: target.clone(),
                    history,
                }
            })
            .collect();
        for (target, bot) in self.targets.iter_mut().zip(scene.bots()) {
            if !bot.dead {
                target.history.record(tick, scene.bot_target(bot));
            }
        }
    }

    /// The bodies the statescript's target searches can find this tick
    /// (`TrackTargets`): the players' bodies as recorded, then the bots, in
    /// slot order; no teams in a free-for-all. A player's explicit owner
    /// and current/primary pair remain stable for each of its bodies; an AI
    /// hero's controller is its AI entity (component 92). A
    /// bot's is its stand-in controller's (`scene::bot_controller_entity`),
    /// an AI too (component 92: the bot's AI definition possesses it). A
    /// player's body lists the Biotic Fields its controller owns.
    pub fn target_candidates(&self, scene: &PreparedScene) -> Vec<TargetCandidate> {
        self.candidates_of(scene, self.players.iter().map(|slot| &slot.target))
    }

    /// Run the graphs' creations and removals. A created entity's graphs
    /// read their creator's body and controller in their birth frame, so
    /// they start with the players' bodies `players` as they are now, not
    /// as the last [`Self::record_poses`] knew them.
    pub fn change_entities(
        &mut self,
        scene: &PreparedScene,
        players: &[PlayerTarget],
        tick: u32,
        changes: Vec<lucy_script::player::EntityChange>,
    ) {
        if !changes.is_empty() {
            let candidates = self.candidates_of(scene, players.iter());
            self.spawned.set_candidates(candidates);
        }
        self.spawned.change_entities(tick, changes);
    }

    fn candidates_of<'a>(
        &self,
        scene: &PreparedScene,
        players: impl Iterator<Item = &'a PlayerTarget>,
    ) -> Vec<TargetCandidate> {
        let free_for_all = scene.map().free_for_all;
        let definitions = scene.graphs().ai_definitions();
        let candidate =
            |entity, team, dead, filter, controller, ai, pose: &TargetPose, tags, health| {
                TargetCandidate {
                    published_hero: None,
                    entity,
                    possession: BodyPossession::same(Some(entity)),
                    team: (!free_for_all).then_some(team),
                    dead,
                    filter,
                    controller,
                    player: None,
                    ai,
                    ai_control: None,
                    feet: pose.feet,
                    eye_position: None,
                    velocity: None,
                    height: pose.height,
                    radius: pose.radius,
                    yaw: pose.yaw,
                    tags,
                    health,
                    spawned: Vec::new(),
                    movement_parent: None,
                    hardpoints: None,
                    transform: Some({
                        let (sin, cos) = pose.yaw.sin_cos();
                        lucy_script::expr::EntityTransform {
                            rows: [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]],
                            translation: pose.feet,
                        }
                    }),
                    model_frames: None,
                }
            };
        players
            .map(|target| {
                let controller = target.ai.map_or(target.owner, |ai| ai.entity);
                TargetCandidate {
                    player: Some(target.owner),
                    possession: target.possession,
                    published_hero: target.published_hero,
                    ai_control: target.ai,
                    spawned: self.spawned.owned_by(target.body),
                    hardpoints: target.hardpoints.clone(),
                    model_frames: target.model_frames.clone(),
                    movement_parent: target.movement_parent,
                    eye_position: target.eye_position,
                    velocity: target.velocity,
                    ..candidate(
                        target.body,
                        target.team,
                        target.dead,
                        target.filter,
                        Some(controller),
                        target.ai.is_some_and(|ai| ai.has_component_92(definitions)),
                        &target.pose,
                        target.tags.clone(),
                        target.health,
                    )
                }
            })
            .chain(scene.bots().iter().enumerate().map(|(slot, bot)| {
                let controller = bot_controller_entity(slot).ok();
                let pose = scene.bot_target(bot);
                let vitals = self
                    .targets
                    .get(slot)
                    .map(|target| target.vitals.lock().expect("bot vitals poisoned"));
                TargetCandidate {
                    hardpoints: scene.body_hardpoints(bot.spawn.body),
                    model_frames: scene.body_model_frames(bot.spawn.body),
                    movement_parent: bot.movement_parent(),
                    eye_position: scene.body_eyes(bot.spawn.body).map(|eyes| {
                        let [x, y, z] = bot.position;
                        [x, y + eyes.height(bot.crouched()), z]
                    }),
                    velocity: Some(bot.body_velocity()),
                    ..candidate(
                        bot.entity,
                        bot.spawn.team,
                        bot.dead,
                        crate::scene::body_filter(
                            lucy_script::vm::BodyRole::TrainingBot,
                            crate::scene::team_bit(bot.spawn.team).expect("bot team is valid"),
                            bot.dead,
                        ),
                        controller,
                        true,
                        &pose,
                        scene.body_tags(bot.spawn.body),
                        vitals.map(|vitals| vitals.health_snapshot()),
                    )
                }
            }))
            .collect()
    }

    /// The bodies of [`Self::target_candidates`] as a player's client
    /// showed them at his commands' views, for his body's target searches
    /// that rewind ([`TargetRewind`]).
    pub fn rewind<'a>(&'a self, scene: &'a PreparedScene, quanta: u32) -> TargetRewind<'a> {
        TargetRewind {
            combat: self,
            scene,
            quanta,
        }
    }

    /// The pools of the bot in `slot` now.
    pub fn bot_vitals(&self, slot: usize) -> Option<std::sync::MutexGuard<'_, Vitals>> {
        self.targets
            .get(slot)
            .map(|target| target.vitals.lock().expect("bot vitals poisoned"))
    }

    /// Pool changes authored by bot graphs (grants, decay and removal),
    /// not combat hits: replicate them without damage/heal credit.
    pub fn take_bot_pool_changes(&mut self, scene: &PreparedScene) -> Vec<BotHit> {
        scene
            .bots()
            .iter()
            .zip(&self.targets)
            .filter_map(|(bot, target)| {
                let mut vitals = target.vitals.lock().expect("bot vitals poisoned");
                let component = vitals.changed_component()?;
                let remaining = vitals.total();
                vitals.clear_changed();
                Some(BotHit {
                    notices: [None, None],
                    health: EntityUpdate {
                        entity: bot.entity,
                        operation: Some(Operation::Update(vec![component])),
                        ..EntityUpdate::default()
                    },
                    bot: bot.entity,
                    dealer: 0,
                    remaining,
                    death: None,
                    healed: 0.0,
                    damage: None,
                    tags: DamageTags::default(),
                    source: None,
                })
            })
            .collect()
    }

    /// The hits on players' bodies since the last call, in order.
    pub fn take_player_hits(&mut self) -> Vec<PlayerHit> {
        std::mem::take(&mut self.player_hits)
    }

    /// The pushes explosions gave players' bodies since the last call, in
    /// order.
    pub fn take_player_pushes(&mut self) -> Vec<PlayerPush> {
        std::mem::take(&mut self.player_pushes)
    }

    /// The environment kills the player's body at `tick` (`map_areas`
    /// module notes: it fell onto the map's catch floor, into a kill volume
    /// or a lethal damage area): a hit on it of [`ENVIRONMENT_DAMAGE`] that
    /// goes the way of any other, so the victim gets 25004, his body the
    /// death message and his board a death, and he respawns after the
    /// mode's time. The match credits it to whoever last knocked the body
    /// ([`KnockCredit`], [`apply_player_hits`]); without one the body is its
    /// own killer ("YOU DIED"), as in a self-inflicted explosion.
    pub fn environment_kill(&mut self, body: u32, team: u8, tick: u32) {
        self.player_hits.push(PlayerHit {
            body,
            shooter: Shooter {
                source: body,
                owner: None,
                team,
                bot: false,
            },
            amount: ENVIRONMENT_DAMAGE,
            critical: false,
            loadout: None,
            frame: tick,
            world_tick: Some(tick),
            heal: false,
            pools: PoolKinds::ALL,
            tags: DamageTags::NONE,
            direction: None,
            environment: true,
            from: None,
            source: None,
            health_pack: false,
            kill: true,
        });
    }

    /// Living bodies other than the firing body. Operation, relationship
    /// and native predicate eligibility are tested against each actual
    /// target by the weapon query, not inferred from synthetic health.
    fn player_candidates<'a>(
        &'a self,
        shooter: Shooter,
        free_for_all: bool,
        pose: impl Fn(&PlayerSlot) -> Option<TargetPose> + 'a,
    ) -> impl Iterator<Item = ActorTarget> + 'a {
        self.players.iter().filter_map(move |slot| {
            let target = &slot.target;
            let enemy = free_for_all || target.team != shooter.team;
            (target.body != shooter.source && !target.dead)
                .then(|| {
                    Some(ActorTarget {
                        entity: target.body,
                        pose: pose(slot)?,
                        relation: if enemy {
                            TargetRelation::Enemy
                        } else {
                            TargetRelation::Ally
                        },
                    })
                })
                .flatten()
        })
    }

    pub fn hitscan(
        &mut self,
        scene: &mut PreparedScene,
        shot: PosedHitscan,
        shooter: Shooter,
        context: ShotContext,
        visible: impl Fn(u32) -> bool,
        accepts: impl FnMut(&ShotEvent, HitFilterPath, u32) -> bool,
    ) -> io::Result<Option<BotHit>> {
        let view = ViewFrame::from_command(&shot.command, context.quanta);
        let ray = HitscanShot::along(
            shot.origin,
            shot.direction,
            shot.reach,
            shot.hit,
            shot.actor_radii,
            shot.map_radius,
        );
        self.fire_hitscan(
            scene,
            shot.shot,
            (&ray, shot.ray_profile),
            shooter,
            view,
            (shot.shot_frame, None),
            context,
            visible,
            accepts,
            shot.direct_volley.as_deref(),
        )
    }

    /// combat.py `_shoot` for a firing bot's hitscan volley: from `origin`
    /// along `direction`, at the poses of this tick, meeting the map as its
    /// volley's ray profile says.
    #[allow(clippy::too_many_arguments)]
    pub fn bot_hitscan(
        &mut self,
        scene: &mut PreparedScene,
        shooter: Shooter,
        origin: Vec3,
        direction: Vec3,
        reach: f64,
        hit: HitDefinition,
        actor_radii: ActorRadii,
        map_radius: f64,
        ray_profile: Option<u64>,
        context: ShotContext,
        source: Option<ShotEvent>,
    ) -> io::Result<Option<BotHit>> {
        let ray = HitscanShot::along(origin, direction, reach, hit, actor_radii, map_radius);
        self.fire_hitscan(
            scene,
            source,
            (&ray, ray_profile),
            shooter,
            ViewFrame::at(context.tick),
            (context.tick, Some(context.tick)),
            context,
            |_| true,
            |_, _, _| false,
            None,
        )
    }

    /// A shot along `ray` meets the map as its volley's ray profile says
    /// ([`PreparedScene::hitscan_wall`]), and the bodies only when the
    /// profile's rays test their hit shapes
    /// ([`PreparedScene::ray_meets_bodies`]).
    #[allow(clippy::too_many_arguments)]
    fn fire_hitscan(
        &mut self,
        scene: &mut PreparedScene,
        source: Option<ShotEvent>,
        (ray, ray_profile): (&HitscanShot, Option<u64>),
        shooter: Shooter,
        view: ViewFrame,
        (shot_frame, world_tick): (u32, Option<u32>),
        context: ShotContext,
        visible: impl Fn(u32) -> bool,
        mut accepts: impl FnMut(&ShotEvent, HitFilterPath, u32) -> bool,
        direct_volley: Option<&DirectHitVolley>,
    ) -> io::Result<Option<BotHit>> {
        let free_for_all = scene.map().free_for_all;
        let bodies = scene.ray_meets_bodies(ray_profile);
        let mut candidates = if bodies {
            Vec::with_capacity(self.players.len() + scene.bots().len())
        } else {
            Vec::new()
        };
        if bodies {
            candidates.extend(self.player_candidates(shooter, free_for_all, |slot| {
                slot.history.at(view, slot.target.pose.clone())
            }));
            candidates.extend(scene.bots().iter().zip(&self.targets).filter_map(
                |(bot, target)| {
                    if bot.dead || bot.entity == shooter.source || !visible(bot.entity) {
                        return None;
                    }
                    target
                        .history
                        .at(view, scene.bot_target(bot))
                        .map(|pose| ActorTarget {
                            entity: bot.entity,
                            pose,
                            relation: if free_for_all || bot.spawn.team != shooter.team {
                                TargetRelation::Enemy
                            } else {
                                TargetRelation::Ally
                            },
                        })
                },
            ));
        }
        let traced = tracing::enabled!(target: "lucy::hits", tracing::Level::DEBUG);
        if traced {
            trace_shot(shooter, shot_frame, view, ray, &candidates);
        }
        let actor = if ray.hit.amount.is_finite() && ray.hit.amount > 0.0 {
            self.actor_query(
                scene,
                &actors::ModelQuery {
                    origin: ray.origin,
                    direction: ray.direction,
                    reach: ray.reach,
                    radius: 0.0,
                    source: Some(shooter.source),
                    ray_profile,
                },
            )?
        } else {
            None
        };
        let met = {
            let (mut wall, bot_scripts, bots, _) = scene.projectile_rays_and_bots();
            let eligible = |entity| {
                let enemy = target_enemy(&self.players, bots, shooter, free_for_all, entity);
                ray.hit.admits_relation(enemy)
                    && ray.hit.filter.is_none_or(|path| {
                        source.is_some_and(|source| {
                            if shooter.bot {
                                bot_scripts.passes_weapon_filter(&source, path, entity)
                            } else {
                                accepts(&source, path, entity)
                            }
                        })
                    })
            };
            ray.resolve(
                &candidates,
                actor.map(|contact| (contact.model.distance, contact.entity)),
                eligible,
                |origin, direction, reach, radius| {
                    wall(
                        origin,
                        direction,
                        reach,
                        ray_profile,
                        if radius > 0.0 {
                            crate::projectile_flight::MapShape::Sphere(radius)
                        } else {
                            crate::projectile_flight::MapShape::Ray
                        },
                    )
                },
            )
            .map_err(io::Error::other)?
        };
        let impact = match met {
            Some(ShotContact::Body(impact)) => Some(impact),
            Some(ShotContact::Map(wall)) => {
                scene.map_impact(wall.entity, wall.node, ray.hit.physical);
                None
            }
            None => None,
        };
        if traced {
            tracing::debug!(
                target: "lucy::hits",
                "shot of {:08X} at frame {shot_frame}: {}",
                shooter.source,
                impact.as_ref().map_or_else(
                    || "missed".to_owned(),
                    |impact| format!(
                        "struck {:08X} at {:.3} m{}",
                        impact.entity,
                        impact.distance,
                        if impact.critical { ", critical" } else { "" }
                    )
                )
            );
        }
        let Some(impact) = impact else {
            if ray.hit.damage && ray.hit.amount > 0.0 {
                self.count_shot(shooter, None);
            }
            return Ok(None);
        };
        let struck = self
            .enemy_of(scene, shooter, impact.entity)
            .then_some(impact.critical);
        if ray.hit.damage && ray.hit.amount > 0.0 {
            self.count_shot(shooter, struck);
        }
        if let Some(aura) = ray.hit.aura {
            self.auras.push(AuraHit {
                body: impact.entity,
                aura,
                instigator: shooter.source,
            });
        }
        let hit = if self.aura_makes_change(scene, ray.hit.aura, impact.entity) {
            None
        } else {
            self.apply_impact(
                scene, shooter, shot_frame, world_tick, context, &impact, None,
            )
        };
        self.apply_direct_force(scene, shooter, &impact, direct_volley, context.tick);
        Ok(hit)
    }

    /// A health change a body's graph made ([`HealthChange`]: quick melee
    /// `0043` st4 strikes what its search found, Biotic Grenade's auras
    /// heal or damage the body they are on), applied as a shot's impact
    /// is: the damage message, the stats, a death and its respawn follow.
    /// Its instigator is the shooter, a player's body or a bot as the match
    /// last placed them, or a server placeable of the map (the spawn room
    /// `0D62` that `0C8E` st13's heal names, `#40`), or a graph-created
    /// actor. Actor targets take the graph's explicit damage/heal choice.
    /// Another instigator changes nothing. The native rule for bodies is
    /// (assumption, as for the shots: combat.py `_enemies`): damage strikes
    /// an enemy of the instigator (anyone in a free-for-all) and the
    /// instigator's own body (the enemy spawn room `0C8E` st45), a heal an
    /// ally or itself; a placeable's change strikes the player's body its
    /// graph named, whatever his team (the graph chose him), and no bot
    /// (the bots run no mode body graph that names one). A bot takes it
    /// only once its create reached the instigator's client (`visible`, as
    /// for a shot); the dead take nothing. As for the shots, quick melee's
    /// search found the bodies as the shooter's client showed them
    /// ([`TargetRewind`]). A change
    /// that carries an aura puts it on the body it struck
    /// ([`Self::take_auras`]).
    pub fn modify_health(
        &mut self,
        scene: &mut PreparedScene,
        change: &HealthChange,
        context: ShotContext,
        visible: impl Fn(u32) -> bool,
    ) -> Option<BotHit> {
        if !(change.amount.is_finite() && change.amount > 0.0) {
            return None;
        }
        // A server placeable, or the mode entity (the Workshop's Kill
        // `1482` without a killer names none, so its instigator falls back
        // to the mode entity): the environment's, as a placeable's.
        let placeable = || {
            change.instigator == GAME_MODE_ENTITY
                || scene
                    .server_placeables()
                    .iter()
                    .any(|placed| placed.entity() == change.instigator)
        };
        let (shooter, environment) = match self.shooter(scene, change.instigator) {
            Some(shooter) => (shooter, false),
            None if placeable() => (
                Shooter {
                    source: change.instigator,
                    owner: None,
                    team: u8::MAX,
                    bot: false,
                },
                true,
            ),
            None => return None,
        };
        let free_for_all = scene.map().free_for_all;
        let target = change.target;
        let aura = change.aura.map(|aura| AuraHit {
            body: target,
            aura,
            instigator: change.instigator,
        });
        if let Some(slot) = self
            .players
            .iter()
            .find(|slot| slot.target.body == target && !slot.target.dead)
        {
            let own = target == shooter.source;
            let teammate = !own && !free_for_all && slot.target.team == shooter.team;
            let takes = environment
                || if change.heal {
                    own || teammate
                } else {
                    !teammate
                };
            if !takes {
                return None;
            }
            let from = (!own).then(|| self.feet(scene, shooter.source)).flatten();
            let direction = from.and_then(|from| damage_direction(from, slot.target.pose.feet));
            let (amount, tags) = self.dealt(
                scene,
                shooter,
                target,
                change.heal,
                change.amount,
                change.tags,
                None,
            );
            self.player_hits.push(PlayerHit {
                body: target,
                shooter,
                amount,
                critical: false,
                loadout: change.loadout,
                frame: change.frame,
                world_tick: None,
                heal: change.heal,
                pools: change.pools,
                tags,
                direction,
                environment: false,
                from,
                source: change.source,
                health_pack: change.heal && change.site.graph == HEALTH_PACK,
                kill: change.kill && !change.heal,
            });
            // Its push (Soundwave's), as an explosion's on another player
            // ([`PlayerPush`]): the owner corrections carry it to his
            // client, which predicts none for another's hit.
            if let Some(push) = change.knockback.filter(|_| !change.heal && !own) {
                self.player_pushes.push(PlayerPush {
                    body: target,
                    push,
                    by: shooter,
                    loadout: change.loadout,
                    speed_cap: None,
                });
            }
            self.auras.extend(aura);
            return None;
        }
        let impact = Impact {
            entity: target,
            distance: 0.0,
            damage: if change.heal { 0.0 } else { change.amount },
            critical: false,
            loadout: change.loadout,
            tags: change.tags,
            heal: if change.heal { change.amount } else { 0.0 },
            pools: change.pools,
            knockback: None,
        };
        if self.apply_actor_impact(
            scene,
            shooter,
            None,
            context,
            &impact,
            None,
            Some(change.heal),
        ) {
            self.auras.extend(aura);
            return None;
        }
        if environment || !visible(target) {
            return None;
        }
        let mut hit =
            self.apply_bot_impact(scene, shooter, change.frame, None, context, &impact, None)?;
        hit.source = change.source;
        self.auras.extend(aura);
        if let Some(push) = change.knockback.filter(|_| !change.heal) {
            scene.knock_bot(target, push, context.tick);
        }
        Some(hit)
    }

    /// The shooter `entity` is: a player's body as the match last placed
    /// it (his player entity, the controller, standing for it: the
    /// Workshop's Heal `137C` names the healer player as its instigator,
    /// `STU_77B0987E(#18739[1])`, where Damage `1483` takes his body with
    /// `STU_CF348C08`), a living bot, or a graph-created actor.
    fn shooter(&self, scene: &PreparedScene, entity: u32) -> Option<Shooter> {
        if let Some(slot) = self
            .players
            .iter()
            .find(|slot| slot.target.body == entity)
            .or_else(|| {
                self.players.iter().find(|slot| {
                    slot.target.owner == entity
                        && slot.target.possession.current() == Some(slot.target.body)
                })
            })
        {
            return Some(Shooter {
                source: slot.target.body,
                owner: Some(slot.target.owner),
                team: slot.target.team,
                bot: false,
            });
        }
        scene
            .bots()
            .iter()
            .enumerate()
            .find(|(_, bot)| bot.entity == entity && !bot.dead)
            .map(|(slot, bot)| Shooter {
                source: entity,
                owner: bot_controller_entity(slot).ok(),
                team: bot.spawn.team,
                bot: true,
            })
            .or_else(|| {
                self.spawned
                    .actors()
                    .find(|actor| actor.entity == entity)
                    .map(|actor| Shooter {
                        source: entity,
                        owner: Some(actor.world.controller),
                        team: u8::try_from(lucy_script::expr::team_from_filter(
                            actor.world.body_filter,
                        ))
                        .unwrap_or(u8::MAX),
                        bot: false,
                    })
            })
    }

    /// Who the players' graphs named their bodies' environment kills
    /// credit since the last call (`STU_545AB3B8`: the Rocket Punch
    /// victim's `0D07` names the puncher before its wall slam), kept as
    /// each body's knock credit ([`WorldDelivery::credit_environment`]):
    /// a player's body or a living bot ([`Self::shooter`]); an entity that
    /// is neither, or none, credits nobody.
    pub fn apply_environment_credits(
        &self,
        scene: &PreparedScene,
        players: &mut [CombatPlayer<'_>],
        now: Duration,
    ) {
        for world in players
            .iter_mut()
            .filter_map(|player| player.world.as_deref_mut())
        {
            for credit in world.take_environment_credits() {
                let by = credit.by.and_then(|entity| self.shooter(scene, entity));
                world.credit_environment(credit.body, by, now);
            }
        }
    }

    /// A hit of `amount` with `tags` on `target` as the shooter's dealt
    /// modifiers make it (`lucy_script::vm::statuses`): a heal scaled
    /// by those of the healing he gives, damage by those of the damage he
    /// deals, as he holds them at the hit ([`Self::dealt_modifiers`]) or,
    /// for a projectile's hit, as `launched` kept them at its launch; with
    /// the tags they added. Their notices wait for the match
    /// ([`Self::take_messages`]).
    #[allow(clippy::too_many_arguments)]
    fn dealt(
        &mut self,
        scene: &PreparedScene,
        shooter: Shooter,
        target: u32,
        heal: bool,
        amount: f64,
        mut tags: DamageTags,
        launched: Option<&[CombatMod]>,
    ) -> (f64, DamageTags) {
        let kind = if heal { HEALING_DEALT } else { DAMAGE_DEALT };
        // A dealt kind has no party filter (`m_5E6F1B8B` is set nowhere).
        let scaled = match launched {
            Some(launched) => combat_scale(launched, kind, &mut tags, &[]),
            None => combat_scale(self.dealt_modifiers(scene, shooter), kind, &mut tags, &[]),
        };
        self.modified.extend(scaled.notices(amount, target));
        (scaled.apply(amount), tags)
    }

    /// The modifiers the shooter holds now: a bot's or actor's from its
    /// existing script world, a player's as [`PlayerTarget::dealt`] has them.
    fn dealt_modifiers<'a>(
        &'a self,
        scene: &'a PreparedScene,
        shooter: Shooter,
    ) -> impl Iterator<Item = &'a CombatMod> {
        let source = shooter.source;
        let bot = shooter
            .bot
            .then(|| scene.bot_scripts().effects(source))
            .flatten()
            .into_iter()
            .flat_map(BodyEffects::modifiers);
        let player = (!shooter.bot)
            .then(|| self.players.iter().find(|slot| slot.target.body == source))
            .flatten()
            .into_iter()
            .flat_map(|slot| &slot.target.dealt);
        let actor = self
            .spawned
            .actors()
            .filter(move |actor| actor.entity == source)
            .flat_map(|actor| actor.world.effects.modifiers());
        bot.chain(player).chain(actor)
    }

    /// The notices of the changes modifiers made to the hits since the
    /// last call (`lucy_script::vm::MODIFIED`), each to the entity its
    /// modifier credits ([`crate::messages`]): the shooters' dealt ones
    /// and the bots' taken ones (a player's taken ones go with his body's
    /// messages, `WorldDelivery::take_messages`).
    pub fn take_messages(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.modified)
    }

    /// The auras the hits put on bodies since the last call, in order.
    pub fn take_auras(&mut self) -> Vec<AuraHit> {
        std::mem::take(&mut self.auras)
    }

    /// The auras the room's spawned entities (Biotic Fields and Orbs) put
    /// on bodies or took off since the last call (`crate::spawned`), for
    /// the bodies' scripts.
    pub fn take_field_auras(&mut self) -> Vec<AuraChange> {
        self.spawned.take_auras()
    }

    /// The health changes the room's spawned actors' graphs made since the
    /// last call (their ModifyHealth states: Zarya's barrier `0256` rid20
    /// takes the damage its aura forwards from itself; Reinhardt's `0096`
    /// rid39 empties his), for the match to apply as hits by their
    /// instigators ([`Self::modify_health`]).
    pub fn take_spawned_health_changes(&mut self) -> Vec<HealthChange> {
        self.spawned.take_health_changes()
    }

    /// The room's spawned scripts participate in the same variable snapshot
    /// as bodies and map placeables.
    pub fn spawned_entity_variables(&self) -> Vec<(u32, Variables)> {
        self.spawned.entity_variables()
    }

    pub fn set_foreign_variables(&mut self, variables: &Arc<[(u32, Variables)]>) {
        self.spawned.set_foreign_variables(variables);
    }

    /// The entities the Invincible states (`STU_D07EBF01`) of the room's
    /// bots and spawned actors hold (`lucy_script::vm::BodyEffects`); the
    /// players' worlds add theirs ([`crate::WorldDelivery::invincible_targets`]).
    pub fn invincible_targets(&self, scene: &PreparedScene) -> Vec<u32> {
        let mut held: Vec<u32> = scene
            .bots()
            .iter()
            .filter_map(|bot| scene.bot_scripts().effects(bot.entity))
            .flat_map(BodyEffects::invincible_targets)
            .collect();
        held.extend(
            self.spawned
                .actors()
                .flat_map(|actor| actor.world.effects.invincible_targets()),
        );
        held
    }

    /// The entities every Invincible state of the match holds this tick
    /// (the players', the bots' and the spawned actors'): a hit on one is
    /// a contact only, its pools whole. A state on one entity's graph may
    /// hold another (Zarya's Projected Barrier, `025C` rid37), so each hit
    /// asks this set as well as the target's own states.
    pub fn set_invincible(&mut self, invincible: &Arc<[u32]>) {
        self.invincible = Arc::clone(invincible);
    }

    /// The stats the room counted since the last call, for the players
    /// they name: what its Biotic Fields' graphs counted (`0258` rid14
    /// "Biotic Fields Deployed", for its owner's player), and what the
    /// server counts itself, as the retail server did (no graph names
    /// them; `refs/reports/StatCredit.md`): a player's damage to the
    /// training bots, his heals of them and the bots he eliminated
    /// ([`Self::apply_bot_impact`]), and his weapons' shots
    /// ([`Self::count_shot`]).
    pub fn take_tracked_stats(&mut self) -> Vec<TrackedStat> {
        let mut stats = self.spawned.take_tracked_stats();
        stats.append(&mut self.counted);
        stats
    }

    /// `amount` of each of `stats` for the player whose body (or entity)
    /// `player` is.
    fn count(&mut self, player: u32, stats: Vec<u64>, amount: f64) {
        self.counted.push(TrackedStat {
            stats,
            amount,
            targets: vec![player],
        });
    }

    /// One shot of a player's volley: a hitscan ray (a pellet of a hitscan
    /// shotgun each), or a projectile once its flight ended. It counts
    /// Shots Fired (`0030`, stat event 9), and Shots Hit (`0031`, event 10)
    /// when it struck an enemy (`struck`: whether that hit was critical,
    /// which also counts Critical Hits `03DE`, event 12), else Shots Missed
    /// (`05F2`, event 63). The board's Weapon Accuracy (`002F`) and Critical
    /// Hit Accuracy (`03E2`) are ratios over them (`game_stat_rules_174.json`).
    /// Assumptions (no data or client code says): every damaging volley of
    /// the hero counts (its abilities' too), a projectile counts as a hit
    /// when it hurt an enemy directly or by its explosion, and a shot that
    /// struck only an ally (a heal) counts as missed. A bot's shots count
    /// nothing.
    fn count_shot(&mut self, shooter: Shooter, struck: Option<bool>) {
        let Some(owner) = shooter.owner.filter(|_| !shooter.bot) else {
            return;
        };
        let mut stats = vec![SHOTS_FIRED];
        match struck {
            Some(critical) => {
                stats.push(SHOTS_HIT);
                if critical {
                    stats.push(CRITICAL_HITS);
                }
            }
            None => stats.push(SHOTS_MISSED),
        }
        self.count(owner, stats, 1.0);
    }

    /// Whether `entity`, a player's body or a bot, is an enemy of
    /// `shooter`: of another team, or anyone else in a free-for-all.
    fn enemy_of(&self, scene: &PreparedScene, shooter: Shooter, entity: u32) -> bool {
        let free_for_all = scene.map().free_for_all;
        let team = self
            .players
            .iter()
            .find(|slot| slot.target.body == entity)
            .map(|slot| slot.target.team)
            .or_else(|| {
                scene
                    .bots()
                    .iter()
                    .find(|bot| bot.entity == entity)
                    .map(|bot| bot.spawn.team)
            });
        team.is_some_and(|team| entity != shooter.source && (free_for_all || team != shooter.team))
    }

    /// The room's spawned entities, which send and take game messages
    /// ([`crate::messages`]).
    pub fn spawned_mut(&mut self) -> &mut SpawnedEntities {
        &mut self.spawned
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step_projectile(
        &mut self,
        scene: &mut PreparedScene,
        shooter: Shooter,
        actor: Option<(ProjectileActorKey, u32)>,
        flight: &mut ProjectileFlight,
        context: ShotContext,
        hits: &mut Vec<BotHit>,
        mut accepts: impl FnMut(&ShotEvent, HitFilterPath, u32) -> bool,
    ) -> io::Result<Option<FlightEnd>> {
        let free_for_all = scene.map().free_for_all;
        let mut candidates = Vec::with_capacity(self.players.len() + scene.bots().len());
        candidates.extend(
            self.player_candidates(shooter, free_for_all, |slot| Some(slot.target.pose.clone())),
        );
        let first_bot = candidates.len();
        candidates.extend(
            scene
                .bots()
                .iter()
                .zip(&self.targets)
                .filter(|(bot, _)| !bot.dead && bot.entity != shooter.source)
                .map(|(bot, _)| ActorTarget {
                    entity: bot.entity,
                    pose: scene.bot_target(bot),
                    relation: if free_for_all || bot.spawn.team != shooter.team {
                        TargetRelation::Enemy
                    } else {
                        TargetRelation::Ally
                    },
                }),
        );
        // Its first step is its launch: it keeps its shooter's dealt
        // modifiers as they are now for all its hits.
        flight.launch(|| {
            self.dealt_modifiers(scene, shooter)
                .filter(|modifier| [DAMAGE_DEALT, HEALING_DEALT].contains(&modifier.kind))
                .cloned()
                .collect()
        });
        let ray_profile = flight.ray_profile();
        // A profile that doesn't test the bodies' hit shapes flies through
        // them (`PreparedScene::ray_meets_bodies`; an assumption: the
        // client's projectiles were not seen to query by their volley's
        // profile, refs report `WeaponRays.md` "Body masks").
        if !scene.ray_meets_bodies(ray_profile) {
            flight.pass_bodies();
        }
        // The flight's sweeps meet the map by its volley's profile, its
        // explosion's sight tests by the explosion's; and the spawned
        // actors' models as a hitscan shot's do ([`Self::actor_query`]):
        // Zarya's barrier before the body it holds.
        let source = flight.source();
        let geometry = Arc::clone(scene.spawn_geometry());
        let body_mask = scene.ray_body_mask(ray_profile);
        let hit_shapes = scene.ray_meets_bodies(ray_profile);
        let deny = scene.ray_deny_mask(ray_profile);
        let shooter_party = self.actor_source_party(scene, shooter.source);
        let mut actor_failure = None;
        let step = {
            let (wall, bot_scripts, bots, _) = scene.projectile_rays_and_bots();
            let players = &self.players;
            let spawned = &mut self.spawned;
            let actors = |origin, direction, reach| {
                let request = actors::ModelQuery {
                    origin,
                    direction,
                    reach,
                    radius: 0.0,
                    source: Some(shooter.source),
                    ray_profile,
                };
                let found = actors::query_actors(
                    spawned,
                    &geometry,
                    &request,
                    body_mask,
                    hit_shapes,
                    deny,
                    free_for_all,
                    Some(shooter_party),
                    |entity| actors::body_party(players, bots, entity),
                );
                match found {
                    Ok(contact) => contact.map(|contact| (contact.model.distance, contact.entity)),
                    Err(error) => {
                        actor_failure.get_or_insert(error);
                        None
                    }
                }
            };
            flight
                .advance_with_actors(
                    context.tick,
                    &candidates,
                    |hit, entity| {
                        let enemy =
                            target_enemy(&self.players, bots, shooter, free_for_all, entity);
                        let Some(hit) = hit else {
                            return enemy;
                        };
                        hit.admits_relation(enemy)
                            && hit.filter.is_none_or(|path| {
                                source.is_some_and(|source| {
                                    if shooter.bot {
                                        bot_scripts.passes_weapon_filter(&source, path, entity)
                                    } else {
                                        accepts(&source, path, entity)
                                    }
                                })
                            })
                    },
                    wall,
                    actors,
                )
                .map_err(io::Error::other)?
        };
        if let Some(error) = actor_failure {
            return Err(error);
        }
        self.auras
            .extend(step.direct_auras.iter().map(|&(body, aura)| AuraHit {
                body,
                aura,
                instigator: shooter.source,
            }));
        if let Some(direct) = flight.direct() {
            for contact in &step.contacts {
                if let ContactKind::Map { entity, node, .. } = contact.kind {
                    scene.map_impact(entity, node, direct.physical);
                }
            }
        }
        if let Some((key, entity)) = actor {
            for contact in &step.contacts {
                self.projectile_events.push(ProjectileActorEvent {
                    key,
                    entity,
                    event: FlightEvent::Contact(*contact),
                    impact_spawn: flight.take_impact_spawn(contact),
                });
            }
            if let Some(end) = &step.end {
                self.projectile_events.push(ProjectileActorEvent {
                    key,
                    entity,
                    event: FlightEvent::End(end.point),
                    impact_spawn: None,
                });
            }
        }
        for impact in &step.impacts {
            tracing::debug!(
                target: "lucy::hits",
                "projectile of {:08X} at tick {}: struck {:08X} at {:.3} m{} for {:.3}",
                shooter.source,
                context.tick,
                impact.entity,
                impact.distance,
                if impact.critical { ", critical" } else { "" },
                impact.damage
            );
            if impact.damage > 0.0 && self.enemy_of(scene, shooter, impact.entity) {
                flight.strike(impact.critical);
            }
            let aura = step
                .direct_auras
                .iter()
                .find(|(body, _)| *body == impact.entity)
                .map(|&(_, aura)| aura);
            if !self.aura_makes_change(scene, aura, impact.entity) {
                hits.extend(self.apply_impact(
                    scene,
                    shooter,
                    context.tick,
                    Some(context.tick),
                    context,
                    impact,
                    flight.launch_modifiers(),
                ));
            }
            self.apply_direct_force(scene, shooter, impact, flight.direct_volley(), context.tick);
        }
        if let Some(end) = &step.end {
            tracing::debug!(
                target: "lucy::hits",
                "projectile of {:08X} ended at tick {} after {:.6} s at {:.3?}, exploded {}",
                shooter.source, context.tick, end.travelled, end.point, end.exploded
            );
        }
        if step.end.is_some() && flight.credits_damage() {
            self.count_shot(shooter, flight.struck());
        }
        // Its explosion pushes the bodies it can reach and hurt, as it
        // pushes its shooter (`ProjectileFlight::blast_push`): the live bots
        // after its damage ([`PreparedScene::knock_bot`]), and other
        // players' bodies through their movers ([`PlayerPush`]; their
        // worlds refuse it to a body the hit killed or can't hurt,
        // [`WorldDelivery::knock`]): not an ally it heals, nor an
        // invulnerable body, as the shooter takes no push where he takes no
        // damage (`WorldDelivery::can_be_damaged`). Beyond Python, which
        // moved no one.
        if step.end.as_ref().is_some_and(|end| end.exploded) {
            for ActorTarget { entity, pose, .. } in &candidates[..first_bot] {
                let enemy = self.players.iter().any(|slot| {
                    slot.target.body == *entity
                        && (free_for_all || slot.target.team != shooter.team)
                });
                if !enemy {
                    continue;
                }
                let push = flight
                    .blast_push(pose, |origin, direction, reach, profile, shape| {
                        scene.projectile_wall(origin, direction, reach, profile, shape)
                    })
                    .map_err(io::Error::other)?;
                if let Some(push) = push {
                    self.player_pushes.push(PlayerPush {
                        body: *entity,
                        push,
                        by: shooter,
                        loadout: flight.blast_loadout(),
                        speed_cap: None,
                    });
                }
            }
            for ActorTarget { entity, pose, .. } in &candidates[first_bot..] {
                if !bot_hurtable(scene, *entity, shooter, free_for_all) {
                    continue;
                }
                let push = flight
                    .blast_push(pose, |origin, direction, reach, profile, shape| {
                        scene.projectile_wall(origin, direction, reach, profile, shape)
                    })
                    .map_err(io::Error::other)?;
                if let Some(push) = push {
                    scene.knock_bot(*entity, push, context.tick);
                }
            }
            // Its aura (Biotic Grenade's `0267`) comes on every living body
            // its rings reach, the shooter's allies and himself included;
            // the aura's graph tells ally from enemy.
            let living_players = self
                .players
                .iter()
                .filter(|slot| !slot.target.dead)
                .map(|slot| (slot.target.body, slot.target.pose.clone()));
            let living_bots = scene
                .bots()
                .iter()
                .filter(|bot| !bot.dead)
                .map(|bot| (bot.entity, scene.bot_target(bot)));
            let mut reached = Vec::new();
            for (body, pose) in living_players.chain(living_bots) {
                let aura = flight
                    .blast_aura(&pose, |origin, direction, reach, profile, shape| {
                        scene.projectile_wall(origin, direction, reach, profile, shape)
                    })
                    .map_err(io::Error::other)?;
                if let Some(aura) = aura {
                    reached.push(AuraHit {
                        body,
                        aura,
                        instigator: shooter.source,
                    });
                }
            }
            self.auras.extend(reached);
        }
        // A player's explosion also reaches his own body (beyond Python,
        // `ProjectileFlight::own_blast`): its damage, never a heal, comes
        // after the others' (no ultimate charge for it: `apply_player_hits`),
        // and its push goes back with the end for his mover.
        let own = match step.end.as_ref().filter(|_| !shooter.bot).and_then(|_| {
            self.players
                .iter()
                .find(|slot| slot.target.body == shooter.source && !slot.target.dead)
        }) {
            Some(slot) => flight
                .own_blast(
                    &slot.target.pose,
                    |origin, direction, reach, profile, shape| {
                        scene.projectile_wall(origin, direction, reach, profile, shape)
                    },
                )
                .map_err(io::Error::other)?,
            None => None,
        };
        if let Some(own) = own.filter(|own| own.damage > 0.0) {
            let launched = flight.launch_modifiers();
            let (amount, tags) = self.dealt(
                scene,
                shooter,
                shooter.source,
                false,
                own.damage,
                own.tags,
                launched,
            );
            self.player_hits.push(PlayerHit {
                body: shooter.source,
                shooter,
                amount,
                critical: false,
                loadout: own.loadout,
                frame: context.tick,
                world_tick: Some(context.tick),
                heal: false,
                pools: PoolKinds::ALL,
                tags,
                direction: Some(own.direction),
                environment: false,
                from: None,
                source: None,
                health_pack: false,
                kill: false,
            });
        }
        Ok(step.end.map(|end| FlightEnd {
            knockback: own.and_then(|own| own.knockback),
            ..end
        }))
    }

    /// combat.py `_shoot` for a firing bot's projectile volley: a rocket
    /// flown by the room from this tick on (`Rocket(..., last_tick=tick)`).
    /// Its id names it when it lands (`take_landed`); none: nothing flies.
    pub fn fire_bot_projectile(
        &mut self,
        shooter: Shooter,
        projectile: PosedProjectile,
        tick: u32,
    ) -> Option<u64> {
        if !projectile.ballistics.damaging() {
            return None;
        }
        let mut flight = ProjectileFlight::new(
            projectile.ballistics,
            projectile.origin,
            crate::weapon_spread::lifted(projectile.direction, projectile.lift),
            Some(tick),
        )?;
        flight.set_source(projectile.shot);
        if flight.direct().is_some_and(|hit| hit.knockback.is_some()) {
            flight.set_direct_volley(DirectHitVolley::new(projectile.shot));
        }
        self.next_rocket += 1;
        let id = self.next_rocket;
        self.rockets.push(BotRocket {
            id,
            shooter,
            flight,
        });
        Some(id)
    }

    /// Fly the bots' rockets for this tick (combat.py `_fly`).
    pub fn step_bot_projectiles(
        &mut self,
        scene: &mut PreparedScene,
        context: ShotContext,
    ) -> io::Result<Vec<BotHit>> {
        let mut hits = Vec::new();
        let mut rockets = std::mem::take(&mut self.rockets);
        let mut failed = None;
        rockets.retain_mut(|rocket| {
            let keep = match self.step_projectile(
                scene,
                rocket.shooter,
                // The separately contracted legacy AI path still has only
                // its rocket id and per-viewer copies, not canonical actors.
                None,
                &mut rocket.flight,
                context,
                &mut hits,
                |_, _, _| false,
            ) {
                Ok(end) => end.is_none(),
                Err(error) => {
                    failed.get_or_insert(error);
                    false
                }
            };
            if !keep {
                self.landed.push(rocket.id);
            }
            keep
        });
        rockets.append(&mut self.rockets);
        self.rockets = rockets;
        failed.map_or(Ok(hits), Err)
    }

    /// combat.py `_damage`: bot and actor pools change here; a player's hit waits
    /// for the match. An ally of the shooter (the hits that strike allies
    /// alone reach one) takes the impact's heal instead (combat.py
    /// `_heal`, leafall903/ORPHEUS (MIT) commit c239a84), and no damage.
    /// `launched`: a projectile's dealt modifiers ([`Self::dealt`]).
    #[allow(clippy::too_many_arguments)]
    fn apply_impact(
        &mut self,
        scene: &mut PreparedScene,
        shooter: Shooter,
        shot_frame: u32,
        world_tick: Option<u32>,
        context: ShotContext,
        impact: &Impact,
        launched: Option<&[CombatMod]>,
    ) -> Option<BotHit> {
        let free_for_all = scene.map().free_for_all;
        if let Some(slot) = self
            .players
            .iter()
            .find(|slot| slot.target.body == impact.entity && !slot.target.dead)
        {
            let heal = !free_for_all && slot.target.team == shooter.team;
            let amount = if heal { impact.heal } else { impact.damage };
            if amount <= 0.0 {
                return None;
            }
            let from = self.feet(scene, shooter.source);
            let direction = from.and_then(|from| damage_direction(from, slot.target.pose.feet));
            let (amount, tags) = self.dealt(
                scene,
                shooter,
                impact.entity,
                heal,
                amount,
                impact.tags,
                launched,
            );
            if amount > 0.0 {
                self.player_hits.push(PlayerHit {
                    body: impact.entity,
                    shooter,
                    amount,
                    critical: impact.critical && !heal,
                    loadout: impact.loadout,
                    frame: shot_frame,
                    world_tick,
                    heal,
                    pools: impact.pools,
                    tags,
                    direction,
                    environment: false,
                    from,
                    source: None,
                    health_pack: false,
                    kill: false,
                });
            }
            return None;
        }
        if self.apply_actor_impact(scene, shooter, world_tick, context, impact, launched, None) {
            return None;
        }
        self.apply_bot_impact(
            scene, shooter, shot_frame, world_tick, context, impact, launched,
        )
    }

    /// Whether the aura a direct hit puts on the body `entity` makes the
    /// hit's health change itself ([`lucy_script::graph::Aura`]
    /// `takes_amount`: Ana's darts, whose `0B95` deals or heals the 70 over
    /// half a second). Auras run on bodies only, so a barrier or a turret
    /// takes the hit's own amount.
    fn aura_makes_change(&self, scene: &PreparedScene, aura: Option<u64>, entity: u32) -> bool {
        aura.and_then(|aura| scene.graphs().aura(aura))
            .is_some_and(|aura| aura.takes_amount)
            && (self.players.iter().any(|slot| slot.target.body == entity)
                || scene.bots().iter().any(|bot| bot.entity == entity))
    }

    fn apply_direct_force(
        &mut self,
        scene: &mut PreparedScene,
        shooter: Shooter,
        impact: &Impact,
        volley: Option<&DirectHitVolley>,
        tick: u32,
    ) {
        use lucy_script::weapons::ForceOrigin;
        if !self.enemy_of(scene, shooter, impact.entity) {
            return;
        }
        let Some(force) = impact.knockback.as_ref() else {
            return;
        };
        if volley.is_some_and(|volley| !volley.claim(impact.entity)) {
            return;
        }
        let origin = match force.origin {
            Some(ForceOrigin::Point(point)) => point,
            Some(ForceOrigin::Entity(entity)) => match self.feet(scene, entity) {
                Some(point) => point,
                None => return,
            },
            None => return,
        };
        let player = self
            .players
            .iter()
            .find(|slot| slot.target.body == impact.entity);
        let pose = if let Some(slot) = player {
            if slot.target.dead {
                return;
            }
            slot.target.pose.clone()
        } else {
            let Some(bot) = scene
                .bots()
                .iter()
                .find(|bot| bot.entity == impact.entity && !bot.dead)
            else {
                return;
            };
            if scene
                .bot_scripts()
                .effects(impact.entity)
                .is_some_and(|effects| effects.invulnerable())
            {
                return;
            }
            scene.bot_target(bot)
        };
        let (unit, distance) = direct_force_line(&pose, origin);
        let Some(push) = force.push(unit, distance) else {
            return;
        };
        if player.is_some() {
            self.player_pushes.push(PlayerPush {
                body: impact.entity,
                push,
                by: shooter,
                loadout: impact.loadout,
                speed_cap: Some(force.speed_cap),
            });
        } else {
            scene.knock_bot_force(impact.entity, push, force.speed_cap, tick);
        }
    }

    /// Where a shooter's feet were as the match last placed them: a
    /// player's body as recorded this tick, else a bot or actor.
    fn feet(&self, scene: &PreparedScene, entity: u32) -> Option<Vec3> {
        self.players
            .iter()
            .find(|slot| slot.target.body == entity)
            .map(|slot| slot.target.pose.feet)
            .or_else(|| {
                scene
                    .bots()
                    .iter()
                    .find(|bot| bot.entity == entity)
                    .map(|bot| bot.position)
                    .or_else(|| {
                        self.spawned
                            .actors()
                            .find(|actor| actor.entity == entity)
                            .map(|actor| actor.model_frame().translation)
                    })
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_bot_impact(
        &mut self,
        scene: &mut PreparedScene,
        shooter: Shooter,
        shot_frame: u32,
        world_tick: Option<u32>,
        context: ShotContext,
        impact: &Impact,
        launched: Option<&[CombatMod]>,
    ) -> Option<BotHit> {
        let board = *scene.board_stats();
        let free_for_all = scene.map().free_for_all;
        let heal = !free_for_all
            && scene
                .bots()
                .iter()
                .any(|bot| bot.entity == impact.entity && bot.spawn.team == shooter.team);
        // The shooter's dealt modifiers, then the bot's statuses and taken
        // modifiers (`vm/statuses.rs`): an invulnerable bot takes no
        // damage, and its graphs' modifiers (their party filters tested on
        // the shooter) scale what it takes (Biotic Grenade's anti-heal and
        // heal boost, Nano Boost's damage reduction).
        let amount = if heal { impact.heal } else { impact.damage };
        if amount <= 0.0 {
            return None;
        }
        let (amount, mut tags) = self.dealt(
            scene,
            shooter,
            impact.entity,
            heal,
            amount,
            impact.tags,
            launched,
        );
        let effects = scene.bot_scripts().effects(impact.entity);
        let invulnerable = effects.is_some_and(|effects| effects.invulnerable());
        let unkillable = effects.and_then(BodyEffects::unkillable);
        // An Invincible state (`STU_D07EBF01`, the bot's own graph's or
        // another body's) keeps its pools whole: the hit is its contact
        // only (`00C8.025`), and its modifiers, which changed nothing,
        // credit no one.
        let invincible = !heal
            && (self.invincible.contains(&impact.entity)
                || effects.is_some_and(|effects| effects.invincible(impact.entity)));
        let taken = if heal { HEALING_TAKEN } else { DAMAGE_TAKEN };
        let scaled =
            scene
                .bot_scripts_mut()
                .combat_scale(impact.entity, taken, &mut tags, shooter.source);
        if !invincible {
            self.modified.extend(scaled.notices(amount, shooter.source));
        }
        let amount = scaled.apply(amount);
        let contact = BotDamage {
            source: shooter.source,
            dealt: 0.0,
            taken: amount,
            tags,
            tick: world_tick.unwrap_or(context.tick),
        };
        if invincible && !invulnerable {
            if scene
                .bots()
                .iter()
                .any(|bot| !bot.dead && bot.entity == impact.entity)
            {
                scene.bot_hurt(impact.entity, &contact);
            }
            return None;
        }
        let (bot, target) = scene
            .bots_mut()
            .iter_mut()
            .zip(&mut self.targets)
            .find(|(bot, _)| !bot.dead && bot.entity == impact.entity)?;
        if heal {
            let given = target
                .vitals
                .lock()
                .expect("bot vitals poisoned")
                .heal_pools(amount, impact.pools);
            let hit = (given > 0.0).then(|| healed_bot(bot, target, given, tags, shooter.source));
            // A player healer's Healing Done counts what the pools took.
            if let Some(owner) = shooter.owner.filter(|_| !shooter.bot && hit.is_some()) {
                self.count(owner, vec![board.healing], given);
            }
            return hit;
        }
        if invulnerable {
            return None;
        }
        let death_tick = world_tick.unwrap_or(context.tick);
        let mut vitals = target.vitals.lock().expect("bot vitals poisoned");
        let result = vitals.damage_with_floor(
            amount,
            Death {
                time: context.now.as_secs_f64(),
                frame: death_tick,
                killer: shooter.source,
            },
            unkillable,
            tags.pools(),
        );
        if result.dealt == 0.0 {
            drop(vitals);
            scene.bot_hurt(impact.entity, &contact);
            return None;
        }
        let mut components = vec![vitals.component()];
        let remaining = vitals.total();
        vitals.clear_changed();
        drop(vitals);
        if result.killed {
            bot.died();
            // Its filter bits say it is dead (`scene` module notes); its
            // team was checked at its create.
            components.extend(bot_filter(bot).ok());
        }
        let health = EntityUpdate {
            entity: bot.entity,
            operation: Some(Operation::Update(components)),
            ..EntityUpdate::default()
        };
        // A bot's hit tells no one (combat.py `_damage`: only a player
        // shooter gets 25001 and 25005).
        let player = !shooter.bot;
        let hit = BotHit {
            notices: [
                player.then_some(CombatNotice::Hit {
                    target: bot.entity,
                    dealt: result.dealt,
                    critical: impact.critical,
                    killed: result.killed,
                    shot_frame,
                }),
                (player && result.killed).then_some(CombatNotice::Elimination {
                    killer: shooter.source,
                    victim: bot.entity,
                    assist: false,
                }),
            ],
            health,
            bot: bot.entity,
            dealer: shooter.source,
            remaining,
            healed: 0.0,
            tags,
            source: None,
            death: result.killed.then_some(BotDeath {
                bot: bot.entity,
                killer: shooter.source,
                critical: impact.critical,
                loadout: impact.loadout,
                tags,
                taken: amount,
                dealt: result.dealt,
                tick: death_tick,
            }),
            damage: (!result.killed).then_some(BotDamage {
                dealt: result.dealt,
                ..contact
            }),
        };
        // A player's board counts the bot as it counts a player's body
        // (`apply_player_hits`): Hero Damage Done for what the pools took,
        // and for the kill Eliminations and Final Blows (the Training Bots
        // are heroes: `016B`, `016E`). A bot's death credits only its
        // killer: no hit log or assist states for bot victims.
        if let Some(owner) = shooter.owner.filter(|_| player) {
            self.count(owner, vec![board.hero_damage], result.dealt);
            if result.killed {
                self.count(owner, vec![board.eliminations, FINAL_BLOWS], 1.0);
            }
        }
        Some(hit)
    }

    /// Apply the native revives requested by the bots' retained graphs.
    /// `0BA8`, not a Rust deadline, chooses when and where each body returns.
    /// A dead bot without a running `0BA8` returns to its spawner the mode's
    /// respawn time after its death: the tutorial's bodies list none (how
    /// retail brings them back is not known), and a bot whose script stopped
    /// has lost it (a stand-in for our gap; the server prints it).
    pub fn revive_bots(
        &mut self,
        scene: &mut PreparedScene,
        tick: u32,
        now: Duration,
    ) -> io::Result<Vec<EntityUpdate>> {
        let mut requests = scene.take_bot_revives();
        for (slot, bot) in scene.bots().iter().enumerate() {
            if !bot.dead || scene.bot_scripts().revives_itself(slot) {
                continue;
            }
            let death = bot.vitals.lock().expect("bot vitals poisoned").death();
            let back = |time| Duration::from_secs_f64(time) + scene.respawn_time();
            if death.is_some_and(|death| back(death.time) <= now) {
                requests.push((
                    slot,
                    lucy_script::vm::RevivePlacement {
                        position: Some(bot.spawn.position),
                        heading: Some(f64::from(bot.spawn.yaw) * 360.0 / 65536.0),
                    },
                ));
            }
        }
        let mut updates = Vec::with_capacity(requests.len());
        for (slot, placement) in requests {
            let target = &mut self.targets[slot];
            let bot = &mut scene.bots_mut()[slot];
            if !bot.dead {
                continue;
            }
            let position = placement.position.unwrap_or(bot.position);
            let yaw = placement
                .heading
                .map_or(bot.yaw, |degrees| degrees * 65536.0 / 360.0);
            bot.revive(position, yaw, tick);
            let entity = bot.entity;
            let filter = bot_filter(bot)?;
            scene.revive_bot_script(slot, tick);
            let mut vitals = target.vitals.lock().expect("bot vitals poisoned");
            let component = vitals.component();
            vitals.clear_changed();
            drop(vitals);
            target.history.discontinue(tick);
            target
                .history
                .record(tick, scene.bot_target(&scene.bots()[slot]));
            updates.push(EntityUpdate {
                entity,
                operation: Some(Operation::Update(vec![component, filter])),
                ..EntityUpdate::default()
            });
        }
        Ok(updates)
    }
}

/// A bot's heal of `given`: its new pools for every client, and no notice
/// (combat.py `_heal` sends none).
fn healed_bot(bot: &Bot, target: &mut Target, given: f64, tags: DamageTags, dealer: u32) -> BotHit {
    let mut vitals = target.vitals.lock().expect("bot vitals poisoned");
    let health = EntityUpdate {
        entity: bot.entity,
        operation: Some(Operation::Update(vec![vitals.component()])),
        ..EntityUpdate::default()
    };
    vitals.clear_changed();
    BotHit {
        notices: [None, None],
        health,
        bot: bot.entity,
        dealer,
        remaining: vitals.total(),
        death: None,
        healed: given,
        damage: None,
        tags,
        source: None,
    }
}

/// One player of a room for the match's side of combat: his controller
/// entity, his peer's world if his game is connected, and his board.
pub struct CombatPlayer<'w> {
    pub entity: u32,
    pub world: Option<&'w mut WorldDelivery>,
    pub stats: &'w mut PlayerStats,
}

fn player_of(players: &[CombatPlayer<'_>], body: u32) -> Option<usize> {
    players.iter().position(|player| {
        player.entity == body
            || player
                .world
                .as_deref()
                .is_some_and(|world| world.belongs_to_player(body))
    })
}

/// How long damage to a body counts toward the eliminations of its death:
/// every player who hurt it within this before it died is credited one
/// (the retail server's own rule: no graph or data names the window).
/// Assumption: 3 s, the rule players measured (Overwatch Wiki, "Common
/// Terms": "any player who dealt any damage to the eliminated enemy hero
/// within 3 seconds before they died will get an Elimination credit"); the
/// debuffs' assist credit outlasts them as long (`STU_0DB9E66B`
/// `m_43B917C6` 3 s), while `1901`'s attacker list keeps a pet's owner 5 s
/// (`refs/reports/StatCredit.md`).
pub const DAMAGE_CREDIT: Duration = Duration::from_secs(3);

/// Whether damage dealt at `at` counts toward a death at `now`
/// ([`DAMAGE_CREDIT`]).
pub fn credits_damage(at: Duration, now: Duration) -> bool {
    now <= at + DAMAGE_CREDIT
}

/// How long a knockback credits the environment kill of the body it
/// knocked ([`KnockCredit`]). The retail server's own rule; no graph or
/// data names it. Assumption: 10 s, as players measured it in OW1 (KarQ,
/// r/OverwatchUniversity 2019-08-24, "1 Environmental Kill Tip for Every
/// Hero": "Wait 10 seconds" is one of four ways to cancel a knockback's
/// credit; `refs/reports/StatCredit.md`).
pub const KNOCKBACK_CREDIT: Duration = Duration::from_secs(10);

/// Who an environment kill of a player's body credits: the last enemy
/// whose delivered push knocked it ([`PlayerPush`]), for [`KNOCKBACK_CREDIT`]
/// after the knock. The retail rule also credits crowd control
/// (`refs/reports/RulesNotes.md` 146; damage alone doesn't); this tracks
/// only the push routes delivered here. The measured ways to cancel
/// it (KarQ, as [`KNOCKBACK_CREDIT`]): a jump, a landing on the ground,
/// and the body's own knockback (its own explosion). Assumptions: a
/// landing cancels it only once the tick's environment kills are dealt
/// ([`Self::settle`]), as a fall ends by landing on the catch floor that
/// kills; the explosions are the only knockbacks the server applies to a
/// player's body.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KnockCredit(Option<Knock>);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Knock {
    body: u32,
    by: Shooter,
    at: Duration,
    landed: bool,
}

impl KnockCredit {
    /// Another's explosion (`by`) knocked `body` at `now`.
    pub fn knocked(&mut self, body: u32, by: Shooter, now: Duration) {
        self.0 = Some(Knock {
            body,
            by,
            at: now,
            landed: false,
        });
    }

    /// The body's own explosion pushed it.
    pub fn own_push(&mut self) {
        self.0 = None;
    }

    /// A graph named who an environment kill of `body` credits at `now`
    /// (`STU_545AB3B8`): `by` as if he knocked it, or nobody.
    pub fn named(&mut self, body: u32, by: Option<Shooter>, now: Duration) {
        match by {
            Some(by) => self.knocked(body, by, now),
            None => self.0 = None,
        }
    }

    /// The body's mover posed a frame that jumped or landed it.
    pub fn posed(&mut self, landed: bool, jumped: bool) {
        if jumped {
            self.0 = None;
        } else if let Some(knock) = self.0.as_mut().filter(|_| landed) {
            knock.landed = true;
        }
    }

    /// The tick's environment kills are dealt: a knock the body landed
    /// from credits no later one.
    pub fn settle(&mut self) {
        if self.0.is_some_and(|knock| knock.landed) {
            self.0 = None;
        }
    }

    /// Who the environment's kill of `body` at `now` credits.
    pub fn credit(&self, body: u32, now: Duration) -> Option<Shooter> {
        self.0
            .filter(|knock| knock.body == body && now <= knock.at + KNOCKBACK_CREDIT)
            .map(|knock| knock.by)
    }
}

/// Final Blows (`002B`): the career counter of the stat event 0
/// (`m_primaryEvent`), the hero board's "Final Blows".
pub(crate) const FINAL_BLOWS: u64 = 0x0860_0000_0000_002b;
/// Shots Fired (`0030`, stat event 9), Shots Hit (`0031`, event 10), Shots
/// Missed (`05F2`, event 63) and Critical Hits (`03DE`, event 12):
/// [`Combat::count_shot`].
const SHOTS_FIRED: u64 = 0x0860_0000_0000_0030;
const SHOTS_HIT: u64 = 0x0860_0000_0000_0031;
const SHOTS_MISSED: u64 = 0x0860_0000_0000_05f2;
const CRITICAL_HITS: u64 = 0x0860_0000_0000_03de;
/// Offensive Assists (`03D4`, stat event 47) and Defensive Assists
/// (`03DA`, event 48), on the support heroes' boards.
const OFFENSIVE_ASSISTS: u64 = 0x0860_0000_0000_03d4;
const DEFENSIVE_ASSISTS: u64 = 0x0860_0000_0000_03da;
/// Environmental Kills (`0362`, stat event 49) and Environmental Deaths
/// (`0365`, event 50): [`apply_player_hits`].
pub(crate) const ENVIRONMENTAL_KILLS: u64 = 0x0860_0000_0000_0362;
pub(crate) const ENVIRONMENTAL_DEATHS: u64 = 0x0860_0000_0000_0365;

/// An assist a player earned on a kill ([`kill_credit`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Assist {
    Offensive,
    Defensive,
}

/// Whom a player's death credits besides its killer ([`kill_credit`]),
/// by slot.
#[derive(Debug, Default, PartialEq)]
pub struct KillCredit {
    /// The players who hurt the victim within [`DAMAGE_CREDIT`] before the
    /// death: an elimination each.
    pub eliminations: Vec<usize>,
    /// The players whose assist states name the victim or one of its
    /// eliminators: an assist each.
    pub assists: Vec<(usize, Assist)>,
}

/// The credit of the death of `victim` (slot and body) killed by `killer`
/// (a player's slot; none: a bot, the environment or his own blow), the
/// retail server's native bookkeeping (no graph credits it):
///
/// - an elimination for every player among `attackers` (the sources of
///   the damage the victim took within [`DAMAGE_CREDIT`]) but the killer
///   and the victim;
/// - an assist for every player an assist state names as its assister
///   (`links`, every player's: `STU_0DB9E66B`, `vm/statuses.rs`): an
///   offensive one (kind 1) when the state's targets hold the victim, a
///   defensive one (kind 2) when they hold the body of a player credited
///   with the elimination (the killer or one in the list above: "the
///   players whose eliminations grant assist credit"). The killer and the
///   victim get none; a player with both kinds gets the defensive one (a
///   player's report, Blizzard forums 2022: "Zen healing someone who kills
///   a discorded target counts as defensive"); an assister may be credited
///   an elimination too. Assumptions, from the Workshop's Start Assist and
///   the kinds' targets (`refs/reports/StatCredit.md`).
///
/// `bodies` are the players' current bodies, by slot; `player_of` names a
/// body's (or player entity's) player.
pub fn kill_credit(
    (victim, victim_body): (usize, u32),
    killer: Option<usize>,
    attackers: &[u32],
    links: &[AssistLink],
    bodies: &[Option<u32>],
    player_of: impl Fn(u32) -> Option<usize>,
) -> KillCredit {
    let others = |slot: &usize| *slot != victim && Some(*slot) != killer;
    let mut eliminations: Vec<usize> = Vec::new();
    for slot in attackers.iter().filter_map(|&source| player_of(source)) {
        if others(&slot) && !eliminations.contains(&slot) {
            eliminations.push(slot);
        }
    }
    let eliminators: Vec<u32> = killer
        .iter()
        .chain(&eliminations)
        .filter_map(|&slot| bodies.get(slot).copied().flatten())
        .collect();
    let mut assists: Vec<(usize, Assist)> = Vec::new();
    for link in links {
        let earned = match link.kind {
            ASSIST_OFFENSIVE if link.targets.contains(&victim_body) => Assist::Offensive,
            ASSIST_DEFENSIVE
                if link
                    .targets
                    .iter()
                    .any(|target| eliminators.contains(target)) =>
            {
                Assist::Defensive
            }
            _ => continue,
        };
        for slot in link
            .assisters
            .iter()
            .filter_map(|&entity| player_of(entity))
        {
            if !others(&slot) {
                continue;
            }
            match assists.iter_mut().find(|(held, _)| *held == slot) {
                Some((_, kind)) if earned == Assist::Defensive => *kind = earned,
                Some(_) => {}
                None => assists.push((slot, earned)),
            }
        }
    }
    KillCredit {
        eliminations,
        assists,
    }
}

/// The hits on players' bodies (combat.py `_damage`, `_tell_hit`,
/// `_died`, `_kill_notice`): the victim's pools take each; a player who hit
/// another gets 25001, Hero Damage Done and ultimate charge for it (his own
/// explosion's damage to himself gives none of them: beyond Python, which
/// never hurt the shooter; self damage gives no charge, game-rules.md 154,
/// and isn't damage done or a hit to show, assumption). A kill counts
/// Deaths for the victim and gives him 25004 ("YOU WERE KILLED BY", or
/// "YOU DIED" for his own blow); another player who killed him gets
/// Eliminations, Final Blows, 25005 and `0093.025` (his body's
/// elimination line, his multikills: [`crate::announcer`]); the others the
/// death credits ([`kill_credit`]) get, for damage, Eliminations, 25005
/// and `0093.025` without the final blow flag, and for an assist its stat
/// (Offensive or Defensive Assists), 25005 as an assist ("ASSIST", unless
/// he has the elimination's) and a place in the death message's assists
/// (`03E7`, the kill feed's assist icons). The environment's kill
/// ([`PlayerHit::environment`]) is the kill of whoever last knocked the
/// body ([`KnockCredit`]), counted as damage of the health it had left
/// (`refs/reports/RulesNotes.md` 146: Hero Damage Done and ultimate charge,
/// no hit marker, assumption), and with an Environmental Kill for a player
/// who knocked it and an Environmental Death for the victim. A heal of an
/// ally (combat.py `_heal`, leafall903/ORPHEUS (MIT) commit c239a84) tells
/// no one: a player healer's Healing Done and ultimate count what the pools
/// took. Returns each player's notices, by slot, and what the hits did
/// between the players ([`PlayerEvent`]), in order.
pub fn apply_player_hits(
    scene: &PreparedScene,
    hits: Vec<PlayerHit>,
    players: &mut [CombatPlayer<'_>],
    tick: u32,
    now: Duration,
) -> (Vec<Vec<CombatNotice>>, Vec<PlayerEvent>) {
    let board = *scene.board_stats();
    let mut notices = vec![Vec::new(); players.len()];
    let mut events = Vec::new();
    for mut hit in hits {
        let Some(victim) = players.iter().position(|player| {
            player
                .world
                .as_deref()
                .is_some_and(|world| world.owns_body(hit.body))
        }) else {
            continue;
        };
        let victim_body = players[victim]
            .world
            .as_deref()
            .and_then(|world| world.body_definition(hit.body));
        if hit.heal {
            let given = players[victim]
                .world
                .as_deref_mut()
                .map_or(0.0, |world| world.heal_body(scene, &hit));
            let healer = hit
                .shooter
                .owner
                .filter(|_| !hit.shooter.bot)
                .and_then(|owner| player_of(players, owner));
            if given > 0.0 {
                events.push(PlayerEvent::Heal {
                    healer: healer.map(|slot| players[slot].entity),
                    healee: players[victim].entity,
                    healed: given,
                    health_pack: hit.health_pack,
                    loadout: hit.loadout,
                });
            }
            if !hit.shooter.bot && hit.shooter.owner.is_some() {
                let target = (hit.body, victim_body);
                credit_healing(
                    scene,
                    players,
                    hit.shooter,
                    target,
                    given,
                    &hit.tags,
                    hit.source,
                );
            }
            continue;
        }
        if hit.environment
            && let Some(by) = players[victim]
                .world
                .as_deref()
                .and_then(|world| world.knocked_by(hit.body, now))
        {
            hit.shooter = by;
        }
        let Some(damage) = players[victim]
            .world
            .as_deref_mut()
            .and_then(|world| world.apply_damage(scene, &hit, tick, now))
        else {
            tracing::debug!(
                target: "lucy::hits",
                "{:08X} took nothing of {:.3} from {:08X}",
                hit.body,
                hit.amount,
                hit.shooter.source
            );
            continue;
        };
        let shooter = hit
            .shooter
            .owner
            .filter(|_| !hit.shooter.bot)
            .and_then(|owner| player_of(players, owner));
        let own_blow = shooter == Some(victim) || hit.shooter.source == hit.body;
        let killer = shooter.filter(|_| !own_blow);
        events.push(PlayerEvent::Damage {
            attacker: shooter.map(|slot| players[slot].entity),
            victim: players[victim].entity,
            dealt: damage.dealt,
            critical: hit.critical,
            environment: hit.environment,
            direction: hit.direction,
            killed: damage.killed,
            loadout: hit.loadout,
        });
        let bodies: Vec<Option<u32>> = players
            .iter()
            .map(|player| {
                player
                    .world
                    .as_deref()
                    .and_then(WorldDelivery::current_body)
            })
            .collect();
        let credit = if damage.killed {
            death_credit(players, (victim, hit.body), killer, &bodies, now)
        } else {
            KillCredit::default()
        };
        let assisters: Vec<u32> = credit
            .assists
            .iter()
            .filter_map(|&(slot, _)| bodies[slot])
            .collect();
        if let Some(world) = players[victim].world.as_deref_mut() {
            world.send_hit_messages(&hit, &damage, &assisters);
        }
        // His body's `0B8B` decides the charge, his own blow's too (none:
        // rid28, the body hit must be hostile to him); its `01C7` plays the
        // hit's sound, the critical one for a critical hit.
        if let Some(world) = shooter.and_then(|shooter| players[shooter].world.as_deref_mut()) {
            let dealt = Dealt::Damage {
                critical: hit.critical,
            };
            world.dealt(
                &scene.shared_graphs(),
                hit.shooter.source,
                hit.body,
                victim_body,
                damage.dealt,
                &hit.tags,
                dealt,
                &damage.drained,
            );
            if let Some(source) = hit.source {
                world.source_dealt(source, hit.body, damage.dealt, &hit.tags, dealt);
            }
        }
        if let Some(shooter) = killer.filter(|_| !hit.environment) {
            notices[shooter].push(CombatNotice::Hit {
                target: hit.body,
                dealt: damage.dealt,
                critical: hit.critical,
                killed: damage.killed,
                shot_frame: hit.frame,
            });
        }
        if let Some(shooter) = killer {
            players[shooter].stats.add(board.hero_damage, damage.dealt);
        }
        if !damage.killed {
            continue;
        }
        players[victim].stats.add(board.deaths, 1.0);
        if hit.environment {
            players[victim].stats.add(ENVIRONMENTAL_DEATHS, 1.0);
            if let Some(slot) = killer {
                players[slot].stats.add(ENVIRONMENTAL_KILLS, 1.0);
            }
        }
        let eliminators = killer
            .map(|slot| (slot, true))
            .into_iter()
            .chain(credit.eliminations.iter().map(|&slot| (slot, false)));
        for (slot, final_blow) in eliminators {
            events.push(PlayerEvent::Elimination {
                player: players[slot].entity,
                victim: players[victim].entity,
                final_blow,
            });
            let player = &mut players[slot];
            player.stats.add(board.eliminations, 1.0);
            if final_blow {
                player.stats.add(FINAL_BLOWS, 1.0);
            }
            if let Some(world) = player.world.as_deref_mut() {
                world.eliminated(
                    &scene.shared_graphs(),
                    tick,
                    hit.body,
                    victim_body,
                    &hit.tags,
                    final_blow,
                );
            }
            let credited = if final_blow {
                Some(hit.shooter.source)
            } else {
                bodies[slot]
            };
            if let Some(credited) = credited {
                notices[slot].push(CombatNotice::Elimination {
                    killer: credited,
                    victim: hit.body,
                    assist: false,
                });
            }
        }
        for &(slot, kind) in &credit.assists {
            players[slot].stats.add(
                match kind {
                    Assist::Offensive => OFFENSIVE_ASSISTS,
                    Assist::Defensive => DEFENSIVE_ASSISTS,
                },
                1.0,
            );
            if let Some(body) = bodies[slot].filter(|_| !credit.eliminations.contains(&slot)) {
                notices[slot].push(CombatNotice::Elimination {
                    killer: body,
                    victim: hit.body,
                    assist: true,
                });
            }
        }
        notices[victim].push(CombatNotice::Death {
            source: hit.shooter.source,
            killed_by: !own_blow,
        });
    }
    (notices, events)
}

/// [`kill_credit`] of a player's death: the victim's recent attackers and
/// every player's assist credits, as their worlds hold them.
fn death_credit(
    players: &[CombatPlayer<'_>],
    victim: (usize, u32),
    killer: Option<usize>,
    bodies: &[Option<u32>],
    now: Duration,
) -> KillCredit {
    let attackers = players[victim.0]
        .world
        .as_deref()
        .map(|world| world.recent_attackers(victim.1, now))
        .unwrap_or_default();
    let links: Vec<AssistLink> = players
        .iter()
        .filter_map(|player| player.world.as_deref())
        .flat_map(WorldDelivery::assist_links)
        .collect();
    kill_credit(victim, killer, &attackers, &links, bodies, |entity| {
        player_of(players, entity)
    })
}

/// Graph, direct-hit and explosion pushes ([`Combat::take_player_pushes`]),
/// after their hits ([`apply_player_hits`]): each goes to the current living
/// body's mover at `now`, with its force cap when authored, and becomes the
/// knock an environment kill credits ([`KnockCredit`]). First, with the tick's
/// environment kills dealt, a knock its body landed from is forgotten
/// ([`KnockCredit::settle`]). Returns the pushes that moved a player's
/// body, as knockbacks between players ([`PlayerEvent::Knockback`]).
pub fn apply_player_pushes(
    pushes: Vec<PlayerPush>,
    players: &mut [CombatPlayer<'_>],
    now: Duration,
) -> Vec<PlayerEvent> {
    for world in players
        .iter_mut()
        .filter_map(|player| player.world.as_deref_mut())
    {
        world.settle_knock();
    }
    let mut events = Vec::new();
    for push in pushes {
        let Some(victim) = players.iter().position(|player| {
            player
                .world
                .as_deref()
                .is_some_and(|world| world.owns_body(push.body))
        }) else {
            continue;
        };
        let attacker = push
            .by
            .owner
            .filter(|_| !push.by.bot)
            .and_then(|owner| player_of(players, owner))
            .map(|slot| players[slot].entity);
        let knocked =
            players[victim]
                .world
                .as_deref_mut()
                .is_some_and(|world| match push.speed_cap {
                    Some(cap) => world.knock_force(push.body, push.push, cap, push.by, now),
                    None => world.knock(push.body, push.push, push.by, now),
                });
        if let Some(attacker) = attacker.filter(|_| knocked) {
            events.push(PlayerEvent::Knockback {
                attacker,
                victim: players[victim].entity,
                push: push.push,
                loadout: push.loadout,
            });
        }
    }
    events
}

/// The healer's Healing Done counts `healed` of `target` (its entity and
/// body definition), and his body takes it as healing done (combat.py
/// `_heal`), when he is a player of the room; so does the heal's `source`
/// besides him (a Biotic Orb, [`WorldDelivery::source_dealt`]).
fn credit_healing(
    scene: &PreparedScene,
    players: &mut [CombatPlayer<'_>],
    healer: Shooter,
    (target, target_body): (u32, Option<u64>),
    healed: f64,
    tags: &DamageTags,
    source: Option<u32>,
) {
    if let Some(slot) = healer
        .owner
        .filter(|_| !healer.bot)
        .and_then(|owner| player_of(players, owner))
        .filter(|_| healed > 0.0)
    {
        players[slot].stats.add(scene.board_stats().healing, healed);
        if let Some(world) = players[slot].world.as_deref_mut() {
            world.dealt(
                &scene.shared_graphs(),
                healer.source,
                target,
                target_body,
                healed,
                tags,
                Dealt::Healing,
                &[],
            );
            if let Some(source) = source {
                world.source_dealt(source, target, healed, tags, Dealt::Healing);
            }
        }
    }
}

/// Allocate native projectile identities once per physical volley and fan
/// the same ordered canonical list out to every viewer. Leased ids already
/// name the owner's original f/index entities.
pub fn show_fired(
    combat: &mut Combat,
    fired: &mut [FiredProjectile],
    worlds: &mut [Option<&mut WorldDelivery>],
    tick: u32,
) {
    for projectile in fired {
        if projectile.token.is_server() {
            projectile
                .entities
                .extend((0..projectile.projectiles).map(|_| combat.seen_ids.next()));
        }
        let shot = (projectile.body, projectile.token);
        for world in worlds.iter_mut().flatten() {
            world.set_projectile_entities(shot, &projectile.entities);
            world.show_projectile(projectile, tick);
        }
    }
}

/// projectiles.py `_show_others` for the firing bots' rockets: every client
/// of the room that has the bot's statescript stream gets its own copy,
/// numbered from the room's `next_seen`, in slot order.
pub fn show_bot_rockets(
    combat: &mut Combat,
    rockets: &[SeenRocket],
    worlds: &mut [Option<&mut WorldDelivery>],
    tick: u32,
) {
    for rocket in rockets {
        for world in worlds.iter_mut().flatten() {
            world.show_bot_rocket(rocket, tick, || combat.seen_ids.next());
        }
    }
}

/// projectiles.py `flown` for the bots' rockets that landed this tick:
/// their copies on every client of the room finish.
pub fn finish_bot_rockets(
    combat: &mut Combat,
    worlds: &mut [Option<&mut WorldDelivery>],
    tick: u32,
) {
    for rocket in std::mem::take(&mut combat.landed) {
        for world in worlds.iter_mut().flatten() {
            world.finish_bot_rocket(rocket, tick);
        }
    }
}

/// projectiles.py `Projectiles.update` for a room, once every player's
/// shots stepped (`WorldDelivery::advance_projectiles`), by slot: an ended
/// shot finishes its copies on the other clients (`_end`); the spawned
/// entities run on their graphs (`crate::spawned`): the Biotic Fields whose
/// shot no longer runs end, the server projectiles whose entity starts
/// graphs (the Biotic Orbs) move with their flights or go with them, the
/// others advance, the fields that opened and the new such flights start,
/// a field its graph removed ends its shot and a projectile its graph
/// removed ends its flight (its copies finish); every client in the world
/// gets each running field's entity once (`_deliver_field`: the owner's
/// parented to each of his canisters that arrived, the others' at the
/// shooter's feet) and the field graph's frame whenever it changes; the
/// fields whose shot no longer runs go (`_end`); then each client's copies
/// of the others' projectiles advance (`_ObservedProjectile.advance`).
pub fn deliver_projectiles(
    scene: &PreparedScene,
    combat: &mut Combat,
    worlds: &mut [Option<&mut WorldDelivery>],
    tick: u32,
) {
    let mut events = Vec::new();
    let changes: Vec<_> = worlds
        .iter_mut()
        .flatten()
        .flat_map(|world| world.take_entity_changes())
        .collect();
    if !changes.is_empty() {
        let candidates = combat.target_candidates(scene);
        combat.spawned.set_candidates(candidates);
    }
    combat.spawned.change_entities(tick, changes);
    for world in worlds.iter_mut().flatten() {
        let (owner, caster) = (world.owner(), (world.skin(), world.team_bit()));
        events.extend(
            world
                .take_projectile_events()
                .into_iter()
                .map(|(body, event)| (owner, caster, body, event)),
        );
    }
    let live: Vec<ShotKey> = worlds
        .iter()
        .flatten()
        .flat_map(|world| world.live_fields())
        .collect();
    combat.spawned.end_unless(&live);
    let mut opened = Vec::new();
    let mut delivers = Vec::new();
    for (owner, caster, body, event) in events {
        match event {
            ProjectileEvent::Ended {
                token,
                index,
                explode,
                drain,
            } => {
                let key = ProjectileActorKey {
                    shot: (body, token),
                    index,
                };
                for world in worlds.iter_mut().flatten() {
                    world.finish_projectile(key, tick, explode, drain);
                }
            }
            ProjectileEvent::ServerEnded {
                token,
                index,
                exploded,
                drain,
            } => {
                let key = ProjectileActorKey {
                    shot: (body, token),
                    index,
                };
                for world in worlds.iter_mut().flatten() {
                    world.finish_server_projectile(key, tick, exploded, drain);
                }
            }
            ProjectileEvent::FieldOpened { token, feet } => {
                opened.push(((body, token), combat.field_ids.next(), feet));
            }
            ProjectileEvent::FieldDeliver {
                token,
                feet,
                parents,
            } => delivers.push((owner, caster, (body, token), feet, parents)),
        }
    }
    let candidates = combat.target_candidates(scene);
    let flights: Vec<ProjectileActorFlight> = worlds
        .iter()
        .flatten()
        .flat_map(|world| world.projectile_flights(tick))
        .collect();
    combat.spawned.advance(tick, candidates, opened, &flights);
    // Admit first-step completed actors before dispatching their contact and end.
    combat
        .spawned
        .receive_projectile_events(tick, combat.projectile_events.drain(..));
    let births: Vec<_> = combat.spawned.take_projectile_births().collect();
    // The output's dependent graph may test the actor's existence at once
    // (`STU_E72F6348`), who shot it (`STU_2B2E2F6D`) and where it is
    // (`STU_0F9E2904`, Sombra's `0C19` st4 and st7): every script world
    // sees this tick's live births before any output is written, not from
    // the next tick's snapshot.
    if !births.is_empty() {
        let candidates = combat.target_candidates(scene);
        for world in worlds.iter_mut().flatten() {
            world.set_target_candidates(&candidates);
        }
    }
    if !births.is_empty()
        && let Some(current) = worlds
            .iter()
            .flatten()
            .next()
            .map(|world| Arc::clone(world.map_variables()))
    {
        let born: Vec<_> = combat
            .spawned
            .entity_variables()
            .into_iter()
            .filter(|(entity, _)| {
                births.iter().any(|(_, born)| born == entity)
                    && !current.iter().any(|(known, _)| known == entity)
            })
            .collect();
        if !born.is_empty() {
            let shared: Arc<[(u32, Variables)]> = current.iter().cloned().chain(born).collect();
            combat.set_foreign_variables(&shared);
            for world in worlds.iter_mut().flatten() {
                world.set_map_variables(&shared);
            }
        }
    }
    for &(key, entity) in &births {
        if key.index() != 0 {
            continue;
        }
        for world in worlds.iter_mut().flatten() {
            match world.publish_projectile_output(key, entity) {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) => {
                    eprintln!("projectile {key:?} birth output failed: {error}");
                    break;
                }
            }
        }
    }
    // Their volleys' commands held the drain for this publication.
    for world in worlds.iter_mut().flatten() {
        world.release_projectile_outputs();
    }
    for shot in combat.spawned.take_ended() {
        for world in worlds.iter_mut().flatten() {
            world.end_field(shot);
        }
    }
    for key in combat.spawned.take_ended_flights() {
        let mut canceled = false;
        for world in worlds.iter_mut().flatten() {
            match world.end_projectile_flight(key) {
                Ok(active) => canceled |= active,
                Err(error) => eprintln!("projectile {key:?} removal failed: {error}"),
            }
        }
        if canceled {
            for world in worlds.iter_mut().flatten() {
                world.finish_server_projectile(key, tick, None, false);
            }
        }
    }
    for (key, frame) in combat.spawned.flight_frames() {
        for world in worlds.iter_mut().flatten() {
            world.set_projectile_frame(key, frame);
        }
    }
    for (key, scale) in combat.spawned.flight_speeds() {
        for world in worlds.iter_mut().flatten() {
            world.set_projectile_flight_speed(key, scale);
        }
    }
    for (owner, (skin, team_bit), shot, feet, parents) in delivers {
        let Some(frame) = combat.spawned.frame(shot) else {
            continue;
        };
        let canisters: Vec<_> = parents.into_iter().map(Some).collect();
        for world in worlds.iter_mut().flatten() {
            let parents: &[Option<u32>] = if world.owner() == owner {
                &canisters
            } else {
                &[None]
            };
            let field = FieldDeliver {
                shot,
                parents,
                feet,
                skin,
                team_bit,
                frame,
            };
            world.deliver_field(&field, &mut combat.field_ids);
            world.refresh_field(shot, frame);
        }
    }
    let live: Vec<ShotKey> = worlds
        .iter()
        .flatten()
        .flat_map(|world| world.live_fields())
        .collect();
    let health_updates = combat.spawned.take_health_updates();
    for world in worlds.iter_mut().flatten() {
        world.end_fields(&live);
        world.advance_observed(tick);
        world.update_spawned_entities(&combat.spawned);
        for update in &health_updates {
            world.queue_health(update.clone());
        }
    }
}

/// The `lucy::hits` debug trace of a hitscan shot: its ray and view,
/// and each candidate body the ray's line passes within 2 m of, as the
/// shot meets it (rewound to the view): its feet and facing, and each
/// critical shape's middle, radius and how far the line passes from it.
fn trace_shot(
    shooter: Shooter,
    shot_frame: u32,
    view: ViewFrame,
    ray: &HitscanShot,
    candidates: &[ActorTarget],
) {
    let [ox, oy, oz] = ray.origin;
    let [dx, dy, dz] = ray.direction;
    // How far the ray's line passes from a point.
    let off = |point: Vec3| {
        let p = [point[0] - ox, point[1] - oy, point[2] - oz];
        let along = (p[0] * dx + p[1] * dy + p[2] * dz).max(0.0);
        let q = [p[0] - dx * along, p[1] - dy * along, p[2] - dz * along];
        (q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt()
    };
    let mut near = String::new();
    for ActorTarget { entity, pose, .. } in candidates {
        let [x, y, z] = pose.feet;
        let middle = [x, y + pose.height * 0.5, z];
        if off(middle) > 2.0 + pose.height * 0.5 {
            continue;
        }
        near.push_str(&format!(
            "; {entity:08X} feet ({x:.3}, {y:.3}, {z:.3}) yaw {:.1}",
            pose.yaw.to_degrees()
        ));
        for (centre, radius) in pose.critical_shapes() {
            near.push_str(&format!(
                " crit ({:.3}, {:.3}, {:.3}) r {radius:.2} off {:.3}",
                centre[0],
                centre[1],
                centre[2],
                off(centre)
            ));
        }
    }
    tracing::debug!(
        target: "lucy::hits",
        "shot of {:08X} at frame {shot_frame} {view:?}: from ({ox:.3}, {oy:.3}, {oz:.3}) along ({dx:.4}, {dy:.4}, {dz:.4}){near}",
        shooter.source,
    );
}

fn target_enemy(
    players: &[PlayerSlot],
    bots: &[Bot],
    shooter: Shooter,
    free_for_all: bool,
    entity: u32,
) -> bool {
    let team = players
        .iter()
        .find(|slot| slot.target.body == entity)
        .map(|slot| slot.target.team)
        .or_else(|| {
            bots.iter()
                .find(|bot| bot.entity == entity)
                .map(|bot| bot.spawn.team)
        });
    entity != shooter.source && team.is_some_and(|team| free_for_all || team != shooter.team)
}

/// Whether `shooter`'s hit can hurt the bot `entity` (`apply_bot_impact`'s
/// gate): alive, an enemy (anyone in a free-for-all) and holding no
/// invulnerable status.
fn bot_hurtable(scene: &PreparedScene, entity: u32, shooter: Shooter, free_for_all: bool) -> bool {
    scene.bots().iter().any(|bot| {
        bot.entity == entity && !bot.dead && (free_for_all || bot.spawn.team != shooter.team)
    }) && !scene
        .bot_scripts()
        .effects(entity)
        .is_some_and(|effects| effects.invulnerable())
}

#[cfg(test)]
mod tests;
