//! The player controller's own statescript: the team's controller graph
//! (`0C90` in the PvP modes and the Practice Range `005A`, the mode's
//! `m_teams[].m_controllerScript`) run on the server against a
//! [`ControllerWorld`], as retail runs it on the player's controller entity.
//! `0C90` starts hero select (st119 → `288A` → `288B` and the team list
//! `288D`) and, for a human owner, the multikill graph `0215` (st116 →
//! st117).
//!
//! The match gives the world the controller's facts (its team, the heroes
//! it may play) and routes the messages the graphs take and send. The
//! server routes `0093.025` today: an elimination, which `0215` counts into
//! multikills ([`ControllerScript::eliminated`]), and [`HERO_SWITCHED`] on
//! each hero switch (`0C90` rid220 keeps #4513/#4514/#4515 for its
//! client-only Watch, the chat line; `288B` rid228 takes the new hero as
//! the pick: [`ControllerScript::hero_switched`]). The graphs also take
//! the client's hero select requests (21616 to `288B`: [`PICK_HERO`],
//! [`OPEN_OR_CLOSE`]) and, where the mode graph runs (the Practice Range's
//! `13C0`), [`RESPAWN_HERE`] from its `0C8F`, its answer to a `0685`: the
//! controller's own after a pick with no possessed body (st122), or the
//! body's `0C8E` at its respawn countdown's end.
//!
//! What the graphs send other entities (`06FF` and `0685` to the mode, ...)
//! waits in [`ControllerScript::take_messages`]; messages to the controller
//! itself run at once (the VM's own routing).
//!
//! Not run (IDA, enabler 4): the body the controller spawns or revives.
//! `0C90` st0 StateHero runs as a plain state, and node 4 `STU_621AF478`
//! (revive the possessed body at `0687`'s spawn point) as an assumed no-op
//! ([`NO_OP_ACTIONS`]): the server creates and possesses bodies in Rust
//! (`replication.rs`), at a pick and at the respawn `0C8E`'s `0685` asks.

use std::{collections::BTreeMap, sync::Arc};

use serde_json::Value as Json;

use crate::{
    expr::{BodyPossession, EntityRelation},
    graph::GraphStore,
    vm::{
        BodyMove, Component, CooldownWrite, GameMessage, InitFault, MAX_INIT_WORK, PlayRequest,
        Root, ScopeChange, ScopeSource, Site, Snapshot, StateKind, TrackedStat, Unknowns,
        VoiceRequest, World,
    },
    voice_lines::{VoiceLine, VoiceState},
    wire::{Value, Variables},
};
use lucy_wire::entity::GAME_MODE_ENTITY;

/// The PvP controller graph (and the Practice Range `005A`'s).
pub const PVP_CONTROLLER: u32 = 0x0c90;
/// `288B`, the hero select screen: the instance the client's 21616 names.
pub const HERO_SELECT_SCREEN: u32 = 0x288b;
/// The multikill graph under `0C90` st117.
pub const MULTIKILLS: u32 = 0x0215;

/// `1361.025` {`005D` hero}: the client picks a hero (to `288B`).
pub const PICK_HERO: u64 = 0x0240_0000_0000_1361;
/// `1360.025` {`05A2` open}: open or close hero select (to `288B`).
pub const OPEN_OR_CLOSE: u64 = 0x0240_0000_0000_1360;
/// `037F.025` {`021E` old hero, `0220` new hero, `0221` player}: a hero
/// switch.
pub const HERO_SWITCHED: u64 = 0x0240_0000_0000_037f;
/// `0093.025` {`0015` victim, `0012` killer, ...}: an elimination by this
/// controller.
pub const ELIMINATION: u64 = 0x0240_0000_0000_0093;
/// `0687.025` {`03A1` spawn point, `03D9` camera seconds}: the mode's
/// respawn hand-off.
pub const RESPAWN_HERE: u64 = 0x0240_0000_0000_0687;

/// `#23689e` (identifier `5C89.01C`), true on a dummy bot's player entity:
/// the server's own (no graph writes it, no client code names it,
/// `owsearch const 5C89.01C`). The graphs read it as "a dummy bot": `0C90`
/// st26/st69/st74 beside `HasComponent92`, the Workshop's Communicate
/// `1D51` rid6 and the Training Partner console's search `265F` rid1, and
/// Set Facing `1DB2` rid15 / Start Facing `1DAC` rid28 take their
/// server-only branch (aim limits on the body, no client to turn it) on
/// it.
pub const DUMMY_BOT: u32 = 23689;

/// #18557e: the hero a Workshop Start Forcing Player To Be Hero gives the
/// controller (`0C90` rid302), for a server frame
/// ([`ControllerScript::forced_hero`]).
const FORCED_HERO: u32 = 18557;

/// Target tag `04CE.06C`: a controller with it skips `0687`'s respawn
/// camera (`0C90` st73).
const RESPAWN_CAMERA_SKIP: u64 = 0x0d60_0000_0000_04ce;
/// Native classes the world answers without knowing the answer is right.
const ASSUMED: &[(&str, &str)] = &[
    ("STU_082FA44E", "the tunable's authored value"),
    // `0C90` st116 asks it of the owner (the multikill switch: a human
    // controller, retail runs `0215` for him); `0215` rid15/rid26 of the
    // victim #393. rid15 wants a hostile victim, not the killer, with
    // neither tag `06AD` nor `031D` (its none-of list): the match applies
    // that before it sends `0093` (`lucy_sim::announcer::counted_victim`).
    ("STU_AC829876", "passes: a human owner, a counted victim"),
    // `288B` rid255/rid256 on a pick: #34707e and #32791 (`288B`'s
    // presence variable) for ForCodeSynced st120. Meaning unknown; left
    // unset, as the hand-built frames had them.
    ("STU_9AD08FCC", "unset"),
    ("STU_F80D09DB", "unset"),
    // `288B` st95 of the possessed body: `Eval_STU_3D5F853C` 0x7FF789833D80
    // is true for an entity whose scene node (component 1) has bit 0 of
    // `+0x230` clear, and that of the entity its component 46 names (none
    // read). Answered: true for a living body; the flag's meaning is not
    // read (assumption: a dead body has it).
    ("STU_3D5F853C", "true for the living possessed body"),
    // `288B` st134 on `0738` (which `0C90` st32 sends its own controller
    // while the mode's `0727` holds and the controller has no body):
    // `!STU_A89D860A() && in spawn room` opens hero select (#2438e). A
    // bool with no fields and no client registration (the base
    // `STUConfigVar` evaluate, `xor al, al`; `tools/stu.py`): the server
    // answers it. Answered false, so a player who joins the Practice Range
    // sees hero select open in the spawn room, as retail shows him
    // (`0CD5` and `0D8E`, its only other readers, are not run here).
    (
        "STU_A89D860A",
        "false: hero select opens on the mode's 0727",
    ),
    // `265F` rid22's filter (the Training Partner pick `1213` in the
    // console's scope 126) and `0C90` rid3/rid164/rid170: the client's
    // array evaluate (slot 5 `0x7FF789C01160`) lists what its host's
    // entity's vtable +624 gives, which the server can't read. Answered:
    // the heroes the controller may play, the list `STU_1AAB4B4F` gives.
    ("STU_AFC074B3", "the heroes the controller may play"),
];

/// A hero a controller may play.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayableHero {
    pub hero: u64,
    /// Its role identifier (`STU_BE1161C0`).
    pub role: Option<u64>,
    /// Its body's entity definition (`m_gameplayEntity`, `STU_94AED9DC`).
    pub body: u64,
}

/// Actions of the controller's graphs whose work the server does in Rust.
/// `STU_621AF478` (`0C90` node 4): revive the possessed body at `0687`'s
/// spawn point #8370 with its heading, on the same hero (a hero change
/// takes StateHero st0). Server-only (no registration of its own:
/// `STUStatescriptAction`'s execute, `RespawnFacing.md`). The server makes
/// a new body at each pick and respawn instead (`replication.rs`
/// `respawn_due`), so the action does nothing here, as in a release build.
const NO_OP_ACTIONS: &[(&str, &str)] = &[(
    "STU_621AF478",
    "no-op: the server makes the respawned body itself",
)];

/// What the controller graph asks outside its own entity.
pub struct ControllerWorld {
    pub graphs: Arc<GraphStore>,
    pub mode: u64,
    /// The game's ruleset ([`GraphStore::mode_variables`]); 0: none.
    pub ruleset: u64,
    /// The controller entity the graph runs on.
    pub entity: u32,
    /// The controller's team index (0 to 4).
    pub team: Option<i64>,
    /// The heroes this controller may play (`STU_1AAB4B4F`, sent to the
    /// mode in `06FF`; `STU_9AE5FC4C` tests a hero against it, then the
    /// HeroSelect limits).
    pub heroes: Vec<PlayableHero>,
    /// Component 44's distinct current and primary bodies.
    pub bodies: BodyPossession,
    /// The hero in the controller's own component 75 (the last
    /// possession's: `scene::Possession`); none before the first.
    /// `STU_93DCDDFD` of the controller reads it, never the body's.
    pub hero: Option<u64>,
    /// Whether the current body is dead: its dead flag #478e, which `288B`
    /// st95 reads (no graph writes it; `lucy_script::bot::DEAD_FLAG`).
    pub body_dead: bool,
    /// The current body's entity variables the graphs read, as the body's
    /// script holds them, stacked values included
    /// ([`ControllerScript::sync_body_variables`]): the Training Partner
    /// console's scope 126 on the controller (`265F` st13) reads
    /// `STU_00707E1E(owner()).#25456`, which its scope 12 on the body
    /// stacks (st17) while the picker is open.
    body_variables: BTreeMap<u32, Value>,
    /// The same authoritative per-tick entity snapshot all script worlds
    /// read, including native actors with no scalar variables. A primary
    /// body that isn't the current one (D.Va's pilot in her mech) is read
    /// from it.
    map_variables: Option<Arc<[(u32, Variables)]>>,
    /// An AI's controller (component 92, `STU_D3EB8D87`). The hero limit
    /// leaves him out: `0C90` st69 broadcasts the pick (`08BE`, `070B`) and
    /// st74 runs hero select's limits (st1) for a human's alone, so a player
    /// may play the hero of an AI beside him.
    pub ai: bool,
    /// Whether the player may pick a hero now (`STU_E4C6AAB4`): the
    /// client reads only component 74 field 6 (ControllerWorld.md, "Client
    /// tools pass (2026-11-16)"), which the server writes from
    /// `replication.rs` `may_change_hero`; that rule feeds this.
    pub may_pick: bool,
    /// The other players' controller entities in the match, each with
    /// its team: the senders of the broadcasts this controller takes
    /// (`0C90` st4/st8/st22 test the sender's team against the owner's).
    pub players: Vec<(u32, i64)>,
    pub unknowns: Unknowns,
    outbox: Vec<GameMessage>,
    /// The voice of the possessed body (its entity) for the controller's
    /// own voice stimuli: their cooldowns and lines' turns.
    voice: (u32, VoiceState),
    /// The lines the controller's voice stimulus states said.
    voices: Vec<VoiceLine>,
    /// The stats the graphs counted (`0215` Multikills, `0C90` Lives and
    /// Time Alive).
    tracked_stats: Vec<TrackedStat>,
    /// The bodies the graphs put somewhere (`STU_CFCE55DC`: a Workshop
    /// Teleport's scope on this controller).
    body_moves: Vec<BodyMove>,
    /// The cooldowns the graphs set on the possessed body's abilities
    /// (`STU_FFF26F80`: a Workshop Set Ability Cooldown's scope).
    cooldowns: Vec<CooldownWrite>,
    /// The scope instances the graphs' scope states opened or closed on
    /// their targets (a Workshop Set Ability 1 Enabled's `1D42` scope on
    /// the possessed body).
    scopes: Vec<ScopeChange>,
}

impl ControllerWorld {
    pub fn new(graphs: Arc<GraphStore>, mode: u64, entity: u32, unknowns: Unknowns) -> Self {
        Self {
            graphs,
            mode,
            ruleset: 0,
            entity,
            team: None,
            heroes: Vec::new(),
            bodies: BodyPossession::default(),
            hero: None,
            body_dead: false,
            body_variables: BTreeMap::new(),
            map_variables: None,
            ai: false,
            may_pick: true,
            players: Vec::new(),
            unknowns,
            outbox: Vec::new(),
            voice: (0, VoiceState::default()),
            voices: Vec::new(),
            tracked_stats: Vec::new(),
            body_moves: Vec::new(),
            cooldowns: Vec::new(),
            scopes: Vec::new(),
        }
    }

    /// The heroes the controller may play, as an array of hero assets.
    fn hero_list(&self) -> Value {
        Value::Array(
            self.heroes
                .iter()
                .map(|listed| Value::Asset(listed.hero))
                .collect(),
        )
    }

    fn playable(&self, hero: u64) -> Option<&PlayableHero> {
        self.heroes.iter().find(|listed| listed.hero == hero)
    }

    fn has_body(&self, entity: u32) -> bool {
        self.bodies.current() == Some(entity) || self.bodies.primary() == Some(entity)
    }

    fn owner(&self, config: &Json, operand: &str) -> bool {
        config
            .get(operand)
            .and_then(|value| value.get("$"))
            .and_then(Json::as_str)
            == Some("STU_B5A0CAF0")
    }

    /// `operand` names the owner's possessed body (`STU_0AC15F78` of the
    /// owner).
    fn possessed_body(&self, config: &Json, operand: &str) -> bool {
        config.get(operand).is_some_and(|body| {
            body.get("$").and_then(Json::as_str) == Some("STU_0AC15F78")
                && self.owner(body, "m_entity")
        })
    }
}

impl World for ControllerWorld {
    fn unknowns(&self) -> Unknowns {
        self.unknowns
    }

    fn assumption(&self, class: &str) -> Option<&'static str> {
        ASSUMED
            .iter()
            .find(|(assumed, _)| *assumed == class)
            .map(|&(_, answer)| answer)
    }

    fn no_op_action(&self, class: &str) -> Option<&'static str> {
        NO_OP_ACTIONS
            .iter()
            .find(|(action, _)| *action == class)
            .map(|&(_, answer)| answer)
    }

    fn ruleset(&mut self, id: u32) -> Option<Value> {
        self.graphs.ruleset_value(id, 0, self.mode, self.ruleset)
    }

    /// The mode entity's variables come from the bundle (`0C5`
    /// `m_3CE93B76` and the game ruleset's over them), as in `ModeWorld`; of
    /// the current body the world knows its dead flag #478e and the
    /// variables its graphs read, of the other bodies the match's snapshot.
    fn entity_variable(&mut self, entity: u32, id: u32) -> Value {
        if self.bodies.current() == Some(entity) {
            if id == BODY_DEAD {
                return Value::Bool(self.body_dead);
            }
            if let Some(value) = self.body_variables.get(&id) {
                return value.clone();
            }
        }
        if let Some(value) = self
            .map_variables
            .as_ref()
            .and_then(|snapshot| snapshot.iter().find(|(current, _)| *current == entity))
            .and_then(|(_, variables)| variables.get(&id))
        {
            return value.clone();
        }
        if entity != GAME_MODE_ENTITY {
            return Value::Null;
        }
        self.graphs
            .mode_variables(self.mode, self.ruleset)
            .and_then(|variables| variables.get(&id).copied())
            .map_or(Value::Null, Value::from)
    }

    /// The controller's selected hero is its own component 75, independent
    /// of possession. No other entity's component resource is published here.
    fn entity_hero(&self, site: Site, entity: u32) -> Option<Option<u64>> {
        (site.entity == self.entity && entity == self.entity).then_some(self.hero)
    }

    fn native(&mut self, _site: Site, config: &Json) -> Option<Value> {
        let class = config.get("$")?.as_str()?;
        match class {
            "STU_A3DEF368" => Some(Value::Entity(GAME_MODE_ENTITY)),
            "STU_082FA44E" => self.graphs.tunables().value(config).map(Value::Float),
            // GetGameMode.
            "STU_37F20D24" => Some(Value::Asset(self.mode)),
            "STU_1AAB4B4F" if self.owner(config, "m_controller") => Some(self.hero_list()),
            "STU_AFC074B3" => Some(self.hero_list()),
            "STU_E4C6AAB4" if self.owner(config, "m_F3E612FD") => Some(Value::Bool(self.may_pick)),
            "STU_A89D860A" => Some(Value::Bool(false)),
            "STU_D3EB8D87" if self.owner(config, "m_00903303") => Some(Value::Bool(self.ai)),
            "STU_AC829876" => Some(Value::Bool(true)),
            "STU_9AD08FCC" | "STU_F80D09DB" => Some(Value::Null),
            "STU_3D5F853C" if self.possessed_body(config, "m_entity") => {
                let dead = self
                    .bodies
                    .primary()
                    .is_none_or(|body| crate::expr::truthy(&self.entity_variable(body, BODY_DEAD)));
                Some(Value::Bool(!dead))
            }
            _ => None,
        }
    }

    fn entity_exists(&self, _site: Site, entity: u32) -> Option<bool> {
        let known = entity == self.entity
            || entity == GAME_MODE_ENTITY
            || self.has_body(entity)
            || self.players.iter().any(|&(player, _)| player == entity)
            || self
                .map_variables
                .as_ref()
                .is_some_and(|snapshot| snapshot.iter().any(|(current, _)| *current == entity));
        Some(known)
    }

    fn entity_team(&self, _site: Site, entity: u32) -> Option<i64> {
        if entity == self.entity || self.has_body(entity) {
            return self.team;
        }
        self.players
            .iter()
            .find(|&&(player, _)| player == entity)
            .map(|&(_, team)| team)
    }

    fn hero_available(&self, _site: Site, controller: u32, hero: u64) -> Option<bool> {
        (controller == self.entity).then(|| self.heroes.iter().any(|listed| listed.hero == hero))
    }

    fn hero_role(&self, _site: Site, hero: u64) -> Option<u64> {
        self.playable(hero)?.role
    }

    /// A hero this controller may play has his body; the server knows no
    /// other's.
    fn hero_body(&self, _site: Site, hero: u64) -> Option<u64> {
        Some(self.playable(hero)?.body)
    }

    /// The one tag the server knows the controller lacks: `04CE`, which
    /// `0C90` st73 tests on `0687` (no graph gives it). Others are unknown,
    /// so a filter on them falls to [`World::native`] (`0C90` st116 asks for
    /// `0069` on the owner: the multikill switch).
    fn has_target_tag(&self, _site: Site, entity: u32, tag: u64) -> Option<bool> {
        (entity == self.entity && tag == RESPAWN_CAMERA_SKIP).then_some(false)
    }

    /// The controller and its bodies ([`EntityRelation::possession`]). A
    /// controller has no owner (component 72); a human controller has no AI
    /// control entity.
    fn related_entity(
        &mut self,
        _site: Site,
        relation: EntityRelation,
        entity: u32,
    ) -> Option<u32> {
        match relation {
            EntityRelation::Owner if entity == self.entity => Some(0),
            EntityRelation::AiControlEntity if entity == self.entity => Some(0),
            _ if entity == self.entity || self.has_body(entity) => {
                relation.possession(entity, Some(self.entity), self.bodies)
            }
            _ => None,
        }
    }

    fn send_message(
        &mut self,
        _source: Site,
        target: u32,
        message: u64,
        parameters: &Variables,
    ) -> bool {
        self.outbox.push(GameMessage {
            sender: self.entity,
            target,
            message,
            parameters: parameters.clone(),
        });
        true
    }

    /// A message to every entity (`STU_1D719351`, `0C90` st5/st21/st70):
    /// queued with the target [`crate::mode::EVERY_ENTITY`], as the mode
    /// graph's.
    fn broadcast_message(&mut self, _source: Site, message: u64, parameters: &Variables) -> bool {
        self.outbox.push(GameMessage {
            sender: self.entity,
            target: crate::mode::EVERY_ENTITY,
            message,
            parameters: parameters.clone(),
        });
        true
    }

    /// A voice stimulus aimed at the controller: the controller has no voice
    /// set, so the body it controls says a server-only one (`0215` st28, the
    /// hero's own line 1.6 s after a third kill, `00C9.078`); of the others
    /// only the length counts.
    fn voice_stimulus(&mut self, _site: Site, request: VoiceRequest) -> Option<f64> {
        if !request.targets.contains(&self.entity) {
            return None;
        }
        let speaker = self.bodies.current()?;
        let set = self.graphs.hero_voice_set(self.hero?);
        if self.voice.0 != speaker {
            self.voice = (speaker, VoiceState::default());
        }
        let voice = &mut self.voice.1;
        if !request.server_only {
            return voice.length(set, &request);
        }
        let line = voice.say(set, speaker, request)?;
        let seconds = line.seconds;
        self.voices.push(line);
        Some(seconds)
    }

    /// The controller's stats wait for the match.
    fn track_stat(&mut self, site: Site, stat: TrackedStat) -> bool {
        if site.entity != self.entity {
            return false;
        }
        self.tracked_stats.push(stat);
        true
    }

    /// The possessed body's move waits for the match, which moves it and
    /// corrects the client ([`ControllerScript::take_body_moves`]); another
    /// body is not this controller's to move.
    fn move_body(&mut self, _site: Site, body_move: BodyMove) -> bool {
        if !self.has_body(body_move.body) {
            return false;
        }
        self.body_moves.push(body_move);
        true
    }

    /// The possessed body's cooldown waits for the match, which writes it
    /// in the body's script ([`ControllerScript::take_cooldowns`]).
    fn set_ability_cooldown(&mut self, _site: Site, cooldown: CooldownWrite) -> bool {
        if !self.has_body(cooldown.body) {
            return false;
        }
        self.cooldowns.push(cooldown);
        true
    }

    /// A scope state's instances on its targets go to the match, which
    /// opens them in the targets' components (as `player.rs`): the
    /// Workshop's Set … Enabled graphs (`1D42`, `1D43`, `1F30`) stack
    /// their entity variables on `STU_69DBE90D(owner())`, the possessed
    /// body, from a scope instance there.
    fn change_scope(&mut self, _site: Site, change: ScopeChange) -> bool {
        self.scopes.push(change);
        true
    }
}

/// The controller graph running on the player's controller entity.
pub struct ControllerScript {
    component: Component,
    world: ControllerWorld,
    frame: u32,
    /// Its bodies changed since the last frame ([`Self::possessed`]).
    repossessed: bool,
}

impl ControllerScript {
    /// Start `graph` as the controller entity's instance 1 at `frame`.
    pub fn start(mut world: ControllerWorld, graph: u32, frame: u32) -> Result<Self, InitFault> {
        let mut component = Component::start(
            Arc::clone(&world.graphs),
            world.entity,
            Variables::new(),
            vec![Root::new(1, graph)],
            frame,
            &mut world,
            MAX_INIT_WORK,
        )?;
        component.advance_frame(frame, &mut world)?;
        Ok(Self {
            component,
            world,
            frame,
            repossessed: false,
        })
    }

    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.component.snapshot()
    }

    /// An entity variable of the controller the server sets itself
    /// ([`DUMMY_BOT`]).
    pub fn set_entity_variable(&mut self, id: u32, value: Value) -> Result<(), InitFault> {
        self.component
            .set_entity_variable(id, value, &mut self.world)
    }

    /// Advance to a later server frame; false for an old one.
    pub fn advance(&mut self, frame: u32) -> Result<bool, InitFault> {
        if frame <= self.frame {
            return Ok(false);
        }
        self.frame = frame;
        if std::mem::take(&mut self.repossessed) {
            self.component.natives_changed(
                &[
                    "STU_F7262B36",
                    "STU_DB742151",
                    "STU_0AC15F78",
                    "STU_00707E1E",
                    "STU_69DBE90D",
                    "STU_93DCDDFD",
                ],
                &mut self.world,
            )?;
        }
        self.component.advance_frame(frame, &mut self.world)?;
        Ok(true)
    }

    /// A game message to the controller entity: every instance's entries
    /// for it take it now. Returns how many did.
    pub fn receive(&mut self, message: u64, parameters: Variables) -> Result<usize, InitFault> {
        self.component
            .receive_message(0, message, parameters, &mut self.world)
    }

    /// A game message the client sent one of the controller's instances
    /// at `frame` (21616 for the controller with that instance: the
    /// action `STU_79A131B4`, 0x7FF789814C20, names its host's entity and
    /// its own instance): the instance's entries for it take it now, with
    /// the controller as its sender, so their filters test it (the Training
    /// Partner pick `1213`, `265F` rid22). Assumption: the client's message
    /// carries its host, the controller, as its sender (`+152`).
    /// Returns how many did.
    pub fn receive_in_instance(
        &mut self,
        frame: u32,
        instance: u16,
        message: u64,
        parameters: Variables,
    ) -> Result<usize, InitFault> {
        self.advance(frame)?;
        let entries =
            self.component
                .queue_message_from(instance, self.world.entity, message, parameters)?;
        if entries != 0 {
            self.component.run_now(&mut self.world)?;
        }
        Ok(entries)
    }

    /// Open or close a scope instance on the controller at `frame`
    /// (`vm/scopes.rs`; the Training Partner console's scope 126).
    pub fn change_scope(
        &mut self,
        frame: u32,
        change: &ScopeChange,
    ) -> Result<Option<u16>, InitFault> {
        self.advance(frame)?;
        self.component.change_scope(change, &mut self.world)
    }

    /// The client's hero select request (21616) at `frame`, to `288B`'s
    /// instance as the client names it: a pick (`1361.025` {`005D` hero})
    /// or an open or close (`1360.025` {`05A2` open}). rid24 takes a pick
    /// the player may make now of a hero he may play; rid22 an open while
    /// he may pick, any close. Returns the hero select state after it, none
    /// without a `288B` instance.
    pub fn hero_select(
        &mut self,
        frame: u32,
        request: HeroSelectRequest,
    ) -> Result<Option<HeroSelectState>, InitFault> {
        self.advance(frame)?;
        let Some(screen) = self.screen() else {
            return Ok(None);
        };
        let (message, parameters) = match request {
            HeroSelectRequest::Pick(hero) => {
                (PICK_HERO, Variables::from([(0x5d, Value::Asset(hero))]))
            }
            HeroSelectRequest::OpenOrClose(open) => {
                (OPEN_OR_CLOSE, Variables::from([(0x5a2, Value::Bool(open))]))
            }
        };
        if self.component.queue_message(screen, message, parameters)? != 0 {
            self.component.run_now(&mut self.world)?;
        }
        Ok(self.hero_select_state())
    }

    /// `288B`'s instance id.
    fn screen(&self) -> Option<u16> {
        self.snapshot()?
            .instances
            .iter()
            .find(|(_, instance)| instance.graph == HERO_SELECT_SCREEN)
            .map(|(&id, _)| id)
    }

    /// What `288B` keeps on the controller entity: #2438e (hero select
    /// open), #2114e (a hero picked) and #13161e (the pick).
    pub fn hero_select_state(&self) -> Option<HeroSelectState> {
        let snapshot = self.snapshot()?;
        self.screen()?;
        let value = |id| {
            snapshot
                .resolved_bindings
                .get(&(0, id))
                .or_else(|| snapshot.variables.get(&id))
        };
        let flag = |id| matches!(value(id), Some(&Value::Bool(true)));
        let pick = match value(PICKED_HERO) {
            Some(&Value::Asset(hero)) if hero != 0 && flag(PICKED) => Some(hero),
            _ => None,
        };
        Some(HeroSelectState {
            open: flag(SELECT_OPEN),
            pick,
        })
    }

    /// The controller's player eliminated `victim` with `killer` (his body)
    /// at `frame`: `0093.025` to the controller, which `0215` counts
    /// (rid14). Parameters: `0015` the victim (#393), `0012` the killer
    /// (#392), `0091` (#1798): `final_blow`, on for the killing blow, off
    /// for an elimination the server credits for damage within the window
    /// before the death (`01CA` rid221 says the elimination line only on
    /// it, so it is the final blow; `0215` counts both, as no mode sets
    /// its #12421 that would ask for the final blow).
    pub fn eliminated(
        &mut self,
        frame: u32,
        victim: u32,
        killer: u32,
        final_blow: bool,
    ) -> Result<(), InitFault> {
        self.advance(frame)?;
        self.receive(
            ELIMINATION,
            Variables::from([
                (0x15, Value::Entity(victim)),
                (0x12, Value::Entity(killer)),
                (0x91, Value::Bool(final_blow)),
            ]),
        )?;
        Ok(())
    }

    /// The controller's player switched from hero `old` to `new` at
    /// `frame`: `037F.025` {`021E` old, `0220` new, `0221` the player's
    /// controller} to the controller. `0C90` rid220 keeps them in
    /// #4513/#4514/#4515 for its client-only Watch (the chat line);
    /// `288B` rid228 takes the new hero as the pick. Returns what `0C90`
    /// keeps, none if it did not take the message.
    pub fn hero_switched(
        &mut self,
        frame: u32,
        old: u64,
        new: u64,
        player: u32,
    ) -> Result<Option<HeroSwitch>, InitFault> {
        self.advance(frame)?;
        self.receive(
            HERO_SWITCHED,
            Variables::from([
                (0x21e, Value::Asset(old)),
                (0x220, Value::Asset(new)),
                (0x221, Value::Entity(player)),
            ]),
        )?;
        Ok(self.hero_switch())
    }

    /// `0C90`'s #4513 (old hero), #4514 (new hero) and #4515 (player).
    pub fn hero_switch(&self) -> Option<HeroSwitch> {
        let instance = self
            .snapshot()?
            .instances
            .values()
            .find(|instance| instance.graph == PVP_CONTROLLER && instance.parent.is_none())?;
        let asset = |id| match instance.variables.get(&id) {
            Some(&Value::Asset(guid)) if guid != 0 => Some(guid),
            _ => None,
        };
        let Some(&Value::Entity(player)) = instance.variables.get(&SWITCH_PLAYER) else {
            return None;
        };
        Some(HeroSwitch {
            old: asset(SWITCH_OLD_HERO)?,
            new: asset(SWITCH_NEW_HERO)?,
            player,
        })
    }

    /// `0215`'s ClientOnlyPulser st21 and #10122 once st21 has pulsed.
    pub fn multikill(&self) -> Option<Multikill> {
        let instance = self
            .snapshot()?
            .instances
            .values()
            .find(|instance| instance.graph == MULTIKILLS)?;
        let StateKind::Pulser { pulses, pulsed_ms } = instance.states.get(&MULTIKILL_PULSER)?.kind
        else {
            return None;
        };
        // rid72 clears #10122 to 0 on every kill before the count picks
        // a stimulus: a kill without a line leaves it so.
        let stimulus = match instance.variables.get(&MULTIKILL_STIMULUS) {
            Some(&Value::Asset(stimulus)) if stimulus != 0 => Some(stimulus),
            _ => None,
        };
        Some(Multikill {
            pulses,
            pulsed_ms,
            stimulus,
        })
    }

    /// The game messages the graphs sent other entities, for the match to
    /// route.
    pub fn take_messages(&mut self) -> Vec<GameMessage> {
        std::mem::take(&mut self.world.outbox)
    }

    /// The lines the controller's voice stimulus states had its possessed
    /// body say since the last call.
    pub fn take_voices(&mut self) -> Vec<VoiceLine> {
        std::mem::take(&mut self.world.voices)
    }

    /// The stats the graphs counted since the last call, in order.
    pub fn take_tracked_stats(&mut self) -> Vec<TrackedStat> {
        std::mem::take(&mut self.world.tracked_stats)
    }

    /// The bodies the graphs put somewhere since the last call (a Workshop
    /// Teleport on this player), for the match to move.
    pub fn take_body_moves(&mut self) -> Vec<BodyMove> {
        std::mem::take(&mut self.world.body_moves)
    }

    /// The cooldowns the graphs set on the possessed body's abilities since
    /// the last call (a Workshop Set Ability Cooldown on this player).
    pub fn take_cooldowns(&mut self) -> Vec<CooldownWrite> {
        std::mem::take(&mut self.world.cooldowns)
    }

    /// The scope instances the graphs' scope states opened or closed on
    /// their targets since the last call, in order, for the match to carry
    /// out in the targets' components.
    pub fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        std::mem::take(&mut self.world.scopes)
    }

    /// The match opened the scope instance `instance` on `target` for the
    /// scope state `source` of this controller: its frame record names it.
    pub fn scope_opened(&mut self, source: ScopeSource, target: u32, instance: u16) {
        self.component.scope_opened(source, target, instance);
    }

    /// Workshop player variable `index` of this player: the controller's
    /// entity variable ([`crate::expr::workshop_variable`]), where the
    /// chase helper `1CCF` moves it too.
    pub fn workshop_variable(&self, index: i64) -> Value {
        self.workshop_variable_ref(index).into_owned()
    }

    /// [`Self::workshop_variable`], borrowed where the script holds it as
    /// it is.
    pub fn workshop_variable_ref(&self, index: i64) -> std::borrow::Cow<'_, Value> {
        self.component
            .entity_value_ref(crate::expr::workshop_variable(index))
    }

    /// Set Workshop player variable `index` of this player.
    pub fn set_workshop_variable(&mut self, index: i64, value: Value) -> Result<(), InitFault> {
        let id = crate::expr::workshop_variable(index);
        self.component
            .set_entity_variable(id, value, &mut self.world)
    }

    /// The hero the Workshop's Start Forcing Player To Be Hero (`1A7B`'s
    /// `0CBC` {`005D`}) makes this player's, while `0C90` holds it: rid302
    /// takes the hero into #18557e when All Heroes has it; st102 (a test of
    /// the mode entity's #22368e) then holds `080D` with it alone to
    /// himself (st90: hero select allows only it) and rid299 sets #940e,
    /// the hero StateHero (st0) plays, to it; a server frame later rid307
    /// clears #18557e. The server makes StateHero's bodies itself.
    pub fn forced_hero(&self) -> Option<u64> {
        match self.component.entity_value(FORCED_HERO) {
            Value::Asset(hero) if hero != 0 => Some(hero),
            _ => None,
        }
    }

    /// Install the same shared current-entity snapshot as the body and
    /// native actor worlds, then invalidate scalar and existence reads.
    pub fn set_map_variables(
        &mut self,
        variables: &Arc<[(u32, Variables)]>,
    ) -> Result<(), InitFault> {
        if self
            .world
            .map_variables
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, variables))
        {
            return Ok(());
        }
        let previous = self.world.map_variables.replace(Arc::clone(variables));
        self.component.foreign_snapshot_changed(
            previous.as_deref().unwrap_or(&[]),
            variables,
            &mut self.world,
        )
    }

    /// The mode entity played a graph on this controller (a Workshop
    /// Chase Variable's helper `1CCF`, [`World::play_script`]).
    pub fn play_script(&mut self, request: &PlayRequest) -> Result<(), InitFault> {
        self.component.play_script(request, &mut self.world)
    }

    /// Update the controller's native component 44 and selected hero
    /// (component 75). The states that read either body pointer see it in
    /// the script's next frame: a pick's frame has hero select still open,
    /// which `288B` st95 closes once the body lives.
    pub fn possessed(&mut self, bodies: BodyPossession, hero: u64) {
        if self.world.bodies == bodies && self.world.hero == Some(hero) {
            return;
        }
        if self.world.bodies.current() != bodies.current() {
            self.world.body_dead = false;
            self.world.body_variables.clear();
        }
        self.world.bodies = bodies;
        self.world.hero = Some(hero);
        self.repossessed = true;
    }

    /// The native hero/possession change finished. `06E4` has no parameters
    /// in any receiving graph: `0C90` st17 copies #13161e into #8738 while
    /// it is held; `288B` st71 sets #2114e, including on the client's owner
    /// frame through its `message` codec's sender entity.
    ///
    /// [INFERENCE] The retail server's StateHero implementation is absent
    /// from the client. Hold this notification after possession commits,
    /// refreshing it on a hero change, not on a same-hero respawn.
    pub fn hero_ready(&mut self, frame: u32) -> Result<(), InitFault> {
        self.advance(frame)?;
        self.component
            .end_message(self.world.entity, HERO_READY, &mut self.world)?;
        self.component.receive_message(
            self.world.entity,
            HERO_READY,
            Variables::new(),
            &mut self.world,
        )?;
        Ok(())
    }

    /// The current body's entity variables that the graphs read, from
    /// `value_of` (what the body's script holds): each changed one
    /// re-evaluates the states that read it, as on the client, where the
    /// controller's graphs read the body's variables themselves.
    pub fn sync_body_variables(
        &mut self,
        value_of: impl Fn(u32) -> Value,
    ) -> Result<(), InitFault> {
        let Some(body) = self.world.bodies.current() else {
            return Ok(());
        };
        let ids: Vec<u32> = self
            .component
            .foreign_reads(body)
            .filter(|&id| id != BODY_DEAD)
            .collect();
        for id in ids {
            let value = value_of(id);
            if self.world.entity_variable(body, id) != value {
                self.world.body_variables.insert(id, value);
                self.component
                    .foreign_variable_changed(body, id, &mut self.world)?;
            }
        }
        Ok(())
    }

    /// The current body died (or, false, lives again): its dead flag
    /// #478e, which `288B` st95 reads.
    pub fn set_body_dead(&mut self, dead: bool) {
        self.world.body_dead = dead;
    }

    /// The graphs the script runs (and its frames are projected with).
    pub fn graphs(&self) -> &GraphStore {
        &self.world.graphs
    }

    /// Component 74 field 6, which the server writes from its own rule:
    /// what `STU_E4C6AAB4` answers.
    pub fn set_may_pick(&mut self, may_pick: bool) {
        self.world.may_pick = may_pick;
    }

    /// The controller entity the graph runs on.
    pub fn entity(&self) -> u32 {
        self.world.entity
    }

    /// The controller's team.
    pub fn team(&self) -> Option<i64> {
        self.world.team
    }

    /// The other players' controllers in the match, with their teams.
    pub fn set_players(&mut self, players: Vec<(u32, i64)>) {
        self.world.players = players;
    }

    /// A message another entity sent the controller or every entity, at
    /// `frame`, from its sender. Another player's controller's `0C90` st5
    /// `068E`, st70 `08BE` and st21 `070B` (`STU_1D719351`): `0C90` st4/st8
    /// keep a teammate's pick (`08BE`) for the hero limit, st22 his role
    /// (`070B`) for the role limit. Returns how many entries took it.
    pub fn receive_from(&mut self, frame: u32, message: &GameMessage) -> Result<usize, InitFault> {
        self.advance(frame)?;
        self.component.receive_message(
            message.sender,
            message.message,
            message.parameters.clone(),
            &mut self.world,
        )
    }

    /// A persistent sender (`sender`) let its message to the controller go
    /// ([`Component::end_message`]).
    pub fn end_message(&mut self, sender: u32, message: u64) -> Result<(), InitFault> {
        self.component.end_message(sender, message, &mut self.world)
    }
}

/// `0215` st21, the ClientOnlyPulser whose client-only plug says #10122.
const MULTIKILL_PULSER: u16 = 21;
/// `0215`'s #10122: the announcer's voice stimulus (`078`).
const MULTIKILL_STIMULUS: u32 = 10122;
/// `0C90`'s hero switch variables (rid220 from `037F.025`).
const SWITCH_OLD_HERO: u32 = 4513;
const SWITCH_NEW_HERO: u32 = 4514;
const SWITCH_PLAYER: u32 = 4515;
/// `288B`'s entity variables: hero select open (#2438e), a hero picked
/// (#2114e) and the pick (#13161e).
const SELECT_OPEN: u32 = 2438;
const PICKED: u32 = 2114;
const PICKED_HERO: u32 = 13161;
/// The native hero-ready notification (`0C90` st17, `288B` st71).
const HERO_READY: u64 = 0x0240_0000_0000_06e4;
/// The possessed body's dead flag #478e (`crate::bot::DEAD_FLAG`).
const BODY_DEAD: u32 = crate::bot::DEAD_FLAG;

/// The client's hero select request (21616 to `288B`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeroSelectRequest {
    /// `1361.025` {`005D` hero}; 0, the null hero, is "Change Hero" as the
    /// heroes assemble.
    Pick(u64),
    /// `1360.025` {`05A2` open}.
    OpenOrClose(bool),
}

/// `288B`'s hero select state: whether the screen is open (#2438e) and
/// the hero picked (#13161e while #2114e).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HeroSelectState {
    pub open: bool,
    pub pick: Option<u64>,
}

/// The last hero switch `0C90` keeps: the old and new hero and the
/// switching player's controller entity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HeroSwitch {
    pub old: u64,
    pub new: u64,
    pub player: u32,
}

/// What `0215` has for the announcer: st21's pulse count and the clock of
/// its last pulse, and #10122.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Multikill {
    pub pulses: u8,
    pub pulsed_ms: u64,
    /// #10122; none once a kill without a line cleared it.
    pub stimulus: Option<u64>,
}

#[cfg(test)]
mod tests {
    #[test]
    fn distinct_body_pointers_and_both_foreign_snapshots_update_live_graph_reads() {
        use serde_json::json;

        const PILOT: u32 = 0xa000_0101;
        const MECH: u32 = 0xa008_0000;
        let owner = json!({"$":"STU_B5A0CAF0"});
        let current = json!({"$":"STU_00707E1E","m_00903303":owner});
        let primary = json!({"$":"STU_0AC15F78","m_entity":owner});
        let both = json!({"$":"STU_69DBE90D","m_entity":owner});
        let variable = |id, entity| {
            json!({
                "$":"STUConfigVarDynamic","m_identifier":id,"m_60DB8F99":entity
            })
        };
        let foreign = |body| {
            json!({
                "$":"STU_919FD47C",
                "m_expression":{
                    "m_opcodes":[14,0,7,0,15,0],"m_dynamicVars":[variable(700,false)]
                },
                "m_configVars":[body]
            })
        };
        let values = [
            current.clone(),
            primary.clone(),
            both,
            foreign(current),
            foreign(primary),
        ];
        let mut nodes = vec![json!({
            "pos":0,"class":"STUStatescriptEntry","uid":0,"rid":0,"remote":-1,
            "state":null,"client_only":false,"server_only":false,
            "fields":{"m_outPlug":{"$":"Plug",
                "links":[[1,"m_beginPlug"],[2,"m_beginPlug"],[3,"m_beginPlug"],
                         [4,"m_beginPlug"],[5,"m_beginPlug"]],"m_FF3DAF1E":[]}}
        })];
        for (index, value) in values.into_iter().enumerate() {
            let position = index + 1;
            nodes.push(json!({
                "pos":position,"class":"STUStatescriptStateStack","uid":position,
                "rid":position,"remote":-1,"state":index,"client_only":false,"server_only":false,
                "fields":{"m_ADEB6E05":false,"m_2BBEEAB8":true,
                    "m_out_Var":variable(600 + index,true),"m_value":value}
            }));
        }
        let graphs = Arc::new(
            GraphStore::from_json(
                &serde_json::to_vec(&json!({
                    "version":1,"bodies":{},"missing":[],"graphs":[{
                        "index":42,"items":nodes.len(),"nodes":nodes,"states":[1,2,3,4,5],
                        "entries":[0],"remote":[],"sync_vars":[],"containers":{},
                        "unknown_nodes":[],"fields":{},
                        "header":{"m_nodesBitCount":4,"m_statesBitCount":4,
                            "m_remoteSyncNodesBitCount":4,"m_syncVarsBitCount":4}
                    }]
                }))
                .unwrap(),
            )
            .unwrap(),
        );
        let mut world = ControllerWorld::new(graphs, 0, CONTROLLER, Unknowns::Refuse);
        world.bodies = BodyPossession::same(Some(PILOT));
        let mut script = ControllerScript::start(world, 42, 10).unwrap();
        assert!(
            script.snapshot().unwrap().diagnostics.is_empty(),
            "{:?}",
            script.snapshot().unwrap().diagnostics
        );
        assert_eq!(
            script.component.foreign_reads(PILOT).collect::<Vec<_>>(),
            [700],
            "both body-member expressions must subscribe before snapshot publication"
        );
        let read = |script: &ControllerScript, id| script.component.entity_value(id);
        let snapshot: Arc<[(u32, Variables)]> = Arc::from([
            (PILOT, Variables::from([(700, Value::Integer(111))])),
            (MECH, Variables::from([(700, Value::Integer(222))])),
        ]);
        script.set_map_variables(&snapshot).unwrap();
        assert!(Arc::ptr_eq(
            script.world.map_variables.as_ref().unwrap(),
            &snapshot
        ));
        assert_eq!(read(&script, 603), Value::Integer(111));
        assert_eq!(read(&script, 604), Value::Integer(111));
        script.possessed(BodyPossession::new(Some(MECH), Some(PILOT)), SOLDIER);
        script.advance(script.frame + 1).unwrap();
        assert_eq!(read(&script, 600), Value::Entity(MECH));
        assert_eq!(read(&script, 601), Value::Entity(PILOT));
        assert_eq!(
            read(&script, 602),
            Value::Array(vec![Value::Entity(MECH), Value::Entity(PILOT)])
        );
        assert_eq!(read(&script, 603), Value::Integer(222));
        assert_eq!(read(&script, 604), Value::Integer(111));
        let site = Site {
            entity: CONTROLLER,
            instance: 1,
            graph: 42,
            node: None,
        };
        for (relation, entity, expected) in [
            (EntityRelation::Controller, PILOT, CONTROLLER),
            (EntityRelation::Controller, MECH, 0),
            (EntityRelation::CurrentPossessor, PILOT, 0),
            (EntityRelation::CurrentPossessor, MECH, CONTROLLER),
        ] {
            assert_eq!(
                script.world.related_entity(site, relation, entity),
                Some(expected)
            );
        }
        let snapshot = Arc::from([
            (PILOT, Variables::from([(700, Value::Integer(333))])),
            (MECH, Variables::from([(700, Value::Integer(444))])),
        ]);
        script.set_map_variables(&snapshot).unwrap();
        assert_eq!(read(&script, 603), Value::Integer(444));
        assert_eq!(read(&script, 604), Value::Integer(333));
        // What the current body's script holds now goes before the
        // snapshot of the tick before, and only for the current body.
        // The states that read it re-evaluate with the script's next run.
        script.sync_body_variables(|_| Value::Integer(555)).unwrap();
        script.component.run_now(&mut script.world).unwrap();
        assert_eq!(read(&script, 603), Value::Integer(555));
        assert_eq!(read(&script, 604), Value::Integer(333));
        script.sync_body_variables(|_| Value::Integer(444)).unwrap();
        script.component.run_now(&mut script.world).unwrap();
        script.possessed(BodyPossession::same(Some(MECH)), SOLDIER);
        script.advance(script.frame + 1).unwrap();
        assert_eq!(read(&script, 601), Value::Entity(MECH));
        assert_eq!(read(&script, 602), Value::Array(vec![Value::Entity(MECH)]));
        assert_eq!(read(&script, 604), Value::Integer(444));
        let empty: Arc<[(u32, Variables)]> = Arc::from([]);
        script.set_map_variables(&empty).unwrap();
        script.sync_body_variables(|_| Value::Null).unwrap();
        script.component.run_now(&mut script.world).unwrap();
        assert_eq!(read(&script, 603), Value::Null);
        assert_eq!(read(&script, 604), Value::Null);
    }

    use super::*;
    use crate::timeline::FRAME_MS;

    const ASSAULT: u64 = 0x0230_0000_0000_0014;
    const ESCORT: u64 = 0x0230_0000_0000_0015;
    /// Practice vs AI's Assault, `0C0:E8`.
    const VERSUS_AI: u64 = 0x0fd0_0000_0000_00e8;
    const RANGE: u64 = 0x0230_0000_0000_005a;
    const SOLDIER: u64 = 0x02e0_0000_0000_006e;
    const CONTROLLER: u32 = 0x10;

    #[test]
    fn controller_native_actor_membership_includes_empty_snapshots_and_retirement() {
        let graphs = Arc::new(
            GraphStore::from_json(br#"{"version":1,"graphs":[],"bodies":{},"missing":[]}"#)
                .unwrap(),
        );
        let mut world = ControllerWorld::new(graphs, 0, CONTROLLER, Unknowns::Refuse);
        let site = Site {
            entity: CONTROLLER,
            instance: 1,
            graph: 1,
            node: None,
        };
        let actor = 0x8001_0000;
        assert_eq!(world.entity_exists(site, actor), Some(false));
        world.map_variables = Some(Arc::from([(actor, Variables::new())]));
        assert_eq!(world.entity_exists(site, actor), Some(true));
        world.map_variables = Some(Arc::from([]));
        assert_eq!(world.entity_exists(site, actor), Some(false));
    }

    /// Forced to another hero while heroes assemble, out of his spawn
    /// room: `288B` st37 stacks hero select open (st36, #2438e) while the
    /// mode holds `0692`, and he may not pick (`STU_E4C6AAB4`). The force
    /// (`0CBC`, `0C90` rid161) makes #940e the forced hero, and the switch
    /// (`037F`, `288B` rid228) his pick, and `288B` loops in one update:
    /// st98 (`!may pick && !#2114e`) stacks #2438e closed above st36, so
    /// st47's false branch sets #2114e (`#940e == #13161e`); st98 ends,
    /// st36 opens #2438e again, and st47's true branch clears #2114e. The
    /// client stops an instance after 1000 events of one due time
    /// ("Stopping runaway script", `0x7FF78AAA21F0`) and keeps the rest of
    /// the component: `288B` goes, `0C90` and its force stay.
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn a_force_out_of_the_spawn_room_as_heroes_assemble_stops_only_hero_select() {
        use lucy_content::heroes::ANA;
        const ASSEMBLE: u64 = 0x0240_0000_0000_0692;
        const FORCE: u64 = 0x0240_0000_0000_0cbc;
        /// The mode entity's count of forces (`0C90` st102).
        const FORCES: u32 = 22368;
        let mut world =
            ControllerWorld::new(GRAPHS.clone(), ESCORT, CONTROLLER, Unknowns::Tolerate);
        world.team = Some(0);
        world.heroes = vec![playable(SOLDIER), playable(ANA)];
        let mut script = ControllerScript::start(world, PVP_CONTROLLER, 1).unwrap();
        let mode: Arc<[(u32, Variables)]> = Arc::from([(
            GAME_MODE_ENTITY,
            Variables::from([(FORCES, Value::Integer(1))]),
        )]);
        script.set_map_variables(&mode).unwrap();
        script.advance(10).unwrap();
        // Soldier lives (`06E4`: st71 sets #2114e) and stands out of his
        // spawn room as heroes start to assemble: st36 opens #2438e, so
        // st47 clears #2114e, and st98 closes #2438e again above st36.
        script.possessed(BodyPossession::same(Some(0x22)), SOLDIER);
        script.hero_ready(11).unwrap();
        script.set_may_pick(false);
        script.advance(12).unwrap();
        script.receive(ASSEMBLE, Variables::new()).unwrap();
        script.advance(20).unwrap();
        assert_eq!(
            script.hero_select_state(),
            Some(HeroSelectState {
                open: false,
                pick: None
            })
        );
        script
            .receive(FORCE, Variables::from([(0x5d, Value::Asset(ANA))]))
            .unwrap();
        script.possessed(BodyPossession::same(Some(0x23)), ANA);
        script.hero_switched(21, SOLDIER, ANA, CONTROLLER).unwrap();
        script.hero_ready(22).unwrap();
        script.advance(30).unwrap();
        assert_eq!(script.hero_select_state(), None);
        assert_eq!(script.forced_hero(), Some(ANA));
    }

    /// `0C90` in `mode`, without a ruleset: the mode's own variables.
    fn start(mode: u64) -> ControllerScript {
        start_in(mode, 0)
    }

    /// The bundle, as the server loads it, with the ruleset defaults: an
    /// unset mode variable reads its schema default (#9548 → `254E`).
    /// Loaded once a test: several start the controller more than once.
    static GRAPHS: std::sync::LazyLock<Arc<GraphStore>> = std::sync::LazyLock::new(|| {
        let root = lucy_testkit::runtime_dir();
        Arc::new(GraphStore::load_runtime(root.join("data"), "game_graphs_174.json.gz").unwrap())
    });

    fn start_in(mode: u64, ruleset: u64) -> ControllerScript {
        let mut world = ControllerWorld::new(GRAPHS.clone(), mode, CONTROLLER, Unknowns::Refuse);
        world.ruleset = ruleset;
        world.team = Some(0);
        world.heroes = vec![playable(SOLDIER)];
        ControllerScript::start(world, PVP_CONTROLLER, 1).unwrap()
    }

    /// `hero` as the catalog lists him.
    fn playable(hero: u64) -> PlayableHero {
        let root = lucy_testkit::runtime_dir();
        let catalog =
            lucy_content::heroes::HeroCatalog::load(root.join("data/game_heroes_174.json"))
                .unwrap();
        let listed = catalog.get(hero).unwrap();
        PlayableHero {
            hero,
            role: listed.role_guid(),
            body: listed.body,
        }
    }

    /// The Practice Range's ruleset `0C0:34` sets the mode entity's hero
    /// limit #9548 to `254D`, which `0C90` st47 (rid87, a Switch on
    /// `ruleset(mode.#9548)`) has no case for: no hero limit state runs and
    /// nothing stacks onto #8430e. Without the ruleset the mode schema
    /// `0008`'s default `254E` takes case 1, st50 (a StateStack) stacks
    /// `#8430e = 1` (then st9 `#8432 = #8430e`, HeroSelect st1's limit):
    /// then the client kept the old hero's preview model next to the new
    /// one in hero select after a switch (game check 2026-11-19,
    /// `ControllerWorld.md`). The graphs load with the ruleset defaults
    /// (`start_in`), as the server's do; without them st47 has no value to
    /// switch on either.
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn a_rulesets_9548_turns_the_hero_limit_off_or_keeps_it() {
        const LIMIT_STATE: u32 = 8430;
        // The stacked value of #8430e (entity scope: instance 0).
        let limit = |mode, ruleset| {
            let mut script = start_in(mode, ruleset);
            script.advance(10).unwrap();
            let snapshot = script.snapshot().unwrap();
            assert!(snapshot.initialization_complete());
            snapshot.resolved_bindings.get(&(0, LIMIT_STATE)).cloned()
        };
        assert_eq!(limit(RANGE, 0), Some(Value::Integer(1)));
        assert_eq!(
            limit(RANGE, lucy_content::maps::PRACTICE_RANGE_RULESET),
            None
        );
        // Escort under `0C0:CE` (9548 = `254E`, the hero limit kept) runs
        // the hero limit states as the Range did without its ruleset;
        // under `0C0:3C` "Payload - No Limits" (9548 = `254D`) they don't.
        assert_eq!(
            limit(ESCORT, 0x0fd0_0000_0000_00ce),
            Some(Value::Integer(1))
        );
        assert_eq!(limit(ESCORT, 0x0fd0_0000_0000_003c), None);
    }

    /// The client's 21616 to `288B` in the VM (Range mode without its
    /// ruleset, so the hero limit states run as in a PvP mode): an open
    /// sets #2438e (rid22); a pick sets #13161e/#2114e (rid24) and the
    /// screen stays open until the picked hero's body lives (st95, a later
    /// frame); an open clears the pick; a dead player's pick closes at once
    /// (st95's dead branch); a hero he played before stays his to pick
    /// again (his own `08BE` broadcast reaches his own `0C90`, whose hero
    /// limit receiver st4 refuses it by its filter `param(9) != owner()`);
    /// without `may_pick` a pick is refused and st98 closes the screen, and
    /// an open is refused (rid22). Every step projects to an owner full
    /// frame.
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn client_requests_drive_hero_select_in_the_vm() {
        use crate::codecs::CodecTable;
        use crate::snapshot::{SnapshotEncoder, View};
        use lucy_content::heroes::{ANA, DAMAGE_ROLE};
        let state = |open, pick| Some(HeroSelectState { open, pick });
        let codecs = CodecTable::client();
        let projects = |script: &ControllerScript| {
            let snapshot = script.snapshot().unwrap();
            assert!(
                snapshot.initialization_complete(),
                "{:?}",
                snapshot.diagnostics
            );
            let encoder = SnapshotEncoder::new(script.graphs(), &codecs);
            let projected = encoder.project(snapshot, View::Owner).unwrap();
            assert_eq!(projected.instance_count(), 5);
            encoder.owner_full(&projected, 1234, 16).unwrap();
        };
        let mut script = start(RANGE);
        script.world.heroes.push(playable(ANA));
        script.advance(10).unwrap();
        assert_eq!(script.hero_select_state(), state(false, None));
        projects(&script);
        let open = script.hero_select(20, HeroSelectRequest::OpenOrClose(true));
        assert_eq!(open.unwrap(), state(true, None));
        let pick = script.hero_select(30, HeroSelectRequest::Pick(SOLDIER));
        assert_eq!(pick.unwrap(), state(true, Some(SOLDIER)));
        // "Change Hero" (the null hero): rid24 takes back the pick; the
        // screen stays open for the next one.
        let change = script.hero_select(31, HeroSelectRequest::Pick(0));
        assert_eq!(change.unwrap(), state(true, None));
        let pick = script.hero_select(32, HeroSelectRequest::Pick(SOLDIER));
        assert_eq!(pick.unwrap(), state(true, Some(SOLDIER)));
        projects(&script);
        // `070B` with the hero's role (node 44, `STU_BE1161C0`) and `08BE`
        // with the pick go to every entity.
        let broadcasts: Vec<_> = script
            .take_messages()
            .into_iter()
            .filter(|message| message.target == crate::mode::EVERY_ENTITY)
            .map(|message| (message.message & 0xffff, message.parameters))
            .collect();
        let role = Variables::from([(0x3c9, Value::Asset(DAMAGE_ROLE))]);
        assert!(broadcasts.contains(&(0x070b, role)), "{broadcasts:?}");
        let picked = Variables::from([(0x5d, Value::Asset(SOLDIER))]);
        assert!(broadcasts.contains(&(0x08be, picked)), "{broadcasts:?}");
        script.possessed(BodyPossession::same(Some(0x20)), SOLDIER);
        script.hero_ready(32).unwrap();
        assert_eq!(
            script.snapshot().unwrap().instances[&1]
                .variables
                .get(&8738),
            Some(&Value::Asset(SOLDIER))
        );
        let screen = script.screen().unwrap();
        assert_eq!(
            script.snapshot().unwrap().instances[&screen].states[&71]
                .tracked
                .len(),
            1
        );
        script.advance(40).unwrap();
        assert_eq!(script.hero_select_state(), state(false, Some(SOLDIER)));
        let reopen = script.hero_select(50, HeroSelectRequest::OpenOrClose(true));
        assert_eq!(reopen.unwrap(), state(true, None));
        let close = script.hero_select(60, HeroSelectRequest::OpenOrClose(false));
        assert_eq!(close.unwrap(), state(false, None));
        script.set_body_dead(true);
        script
            .hero_select(70, HeroSelectRequest::OpenOrClose(true))
            .unwrap();
        let dead = script.hero_select(80, HeroSelectRequest::Pick(ANA));
        assert_eq!(dead.unwrap(), state(false, Some(ANA)));
        script.possessed(BodyPossession::same(Some(0x21)), ANA);
        script.hero_ready(80).unwrap();
        assert_eq!(
            script.snapshot().unwrap().instances[&1]
                .variables
                .get(&8738),
            Some(&Value::Asset(ANA))
        );
        script
            .hero_select(90, HeroSelectRequest::OpenOrClose(true))
            .unwrap();
        let back = script.hero_select(92, HeroSelectRequest::Pick(SOLDIER));
        assert_eq!(back.unwrap(), state(true, Some(SOLDIER)));
        script.possessed(BodyPossession::same(Some(0x22)), SOLDIER);
        script.hero_ready(92).unwrap();
        assert_eq!(
            script.snapshot().unwrap().instances[&1]
                .variables
                .get(&8738),
            Some(&Value::Asset(SOLDIER))
        );
        script
            .hero_select(94, HeroSelectRequest::OpenOrClose(true))
            .unwrap();
        script.set_may_pick(false);
        let refused = script.hero_select(100, HeroSelectRequest::Pick(SOLDIER));
        assert_eq!(refused.unwrap(), state(false, None));
        let closed = script.hero_select(110, HeroSelectRequest::OpenOrClose(true));
        assert_eq!(closed.unwrap(), state(false, None));
        projects(&script);
    }

    /// The hero limit of a PvP mode is among the players: a human
    /// teammate's pick (his `08BE`) is refused, and the same hero is the
    /// player's to pick when an AI beside him plays it, whose controller
    /// sends no `08BE`. The AI itself may pick what a player has.
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn a_player_may_pick_an_ai_teammates_hero_but_not_a_players() {
        const TEAMMATE: u32 = CONTROLLER + 0x100;
        const PICKED: u64 = 0x0240_0000_0000_08be;
        let start = |entity, other, ai| {
            let mut world = ControllerWorld::new(GRAPHS.clone(), ASSAULT, entity, Unknowns::Refuse);
            world.ruleset = VERSUS_AI;
            world.team = Some(0);
            world.heroes = vec![playable(SOLDIER)];
            world.players = vec![(other, 0)];
            world.ai = ai;
            ControllerScript::start(world, PVP_CONTROLLER, 1).unwrap()
        };
        let pick = |script: &mut ControllerScript| {
            script.advance(10).unwrap();
            script
                .hero_select(20, HeroSelectRequest::OpenOrClose(true))
                .unwrap();
            script
                .hero_select(30, HeroSelectRequest::Pick(SOLDIER))
                .unwrap()
                .and_then(|state| state.pick)
        };
        let broadcasts = |script: &mut ControllerScript| -> Vec<GameMessage> {
            script
                .take_messages()
                .into_iter()
                .filter(|message| message.message == PICKED)
                .collect()
        };
        for (ai, taken) in [(false, true), (true, false)] {
            let mut teammate = start(TEAMMATE, CONTROLLER, ai);
            assert_eq!(pick(&mut teammate), Some(SOLDIER));
            let sent = broadcasts(&mut teammate);
            assert_eq!(!sent.is_empty(), taken, "{sent:?}");
            let mut player = start(CONTROLLER, TEAMMATE, false);
            for message in &sent {
                player.receive_from(5, message).unwrap();
            }
            assert_eq!(pick(&mut player), (!taken).then_some(SOLDIER));
            if !taken {
                let mut ai = start(TEAMMATE, CONTROLLER, true);
                for message in &broadcasts(&mut player) {
                    ai.receive_from(5, message).unwrap();
                }
                assert_eq!(pick(&mut ai), Some(SOLDIER));
            }
        }
    }

    /// The mode's `0727` (held to every entity from the match's start,
    /// `0F4A` st22 / `13C0` st1) opens hero select for a player with no
    /// body and keeps it open, in any phase, until he has one: `0C90` st28
    /// → st30 (no possessed body) → st29, whose st32 holds `0738` to its
    /// own controller → `288B` st126 → st134 (`!STU_A89D860A()` and may
    /// pick) → st130 stacks #2438e true. His own close doesn't shut it
    /// (rid22 writes the value under the stack). Once his picked hero's
    /// body lives, st30 lets `0738` go, the stack ends and st95 closes it.
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn the_modes_0727_keeps_hero_select_open_until_the_player_has_a_body() {
        const MODE_CONTROLLERS: u64 = 0x0240_0000_0000_0727;
        let state = |open, pick| Some(HeroSelectState { open, pick });
        let mut script = start(ESCORT);
        script.advance(10).unwrap();
        assert_eq!(script.hero_select_state(), state(false, None));
        script.receive(MODE_CONTROLLERS, Variables::new()).unwrap();
        script.advance(11).unwrap();
        assert_eq!(script.hero_select_state(), state(true, None));
        let close = script.hero_select(20, HeroSelectRequest::OpenOrClose(false));
        assert_eq!(close.unwrap(), state(true, None));
        let pick = script.hero_select(30, HeroSelectRequest::Pick(SOLDIER));
        assert_eq!(pick.unwrap(), state(true, Some(SOLDIER)));
        script.possessed(BodyPossession::same(Some(0x20)), SOLDIER);
        script.advance(40).unwrap();
        assert_eq!(script.hero_select_state(), state(false, Some(SOLDIER)));
    }

    /// The mode's respawn hand-off in the Practice Range: a pick with no
    /// possessed body sends `0685` {`0221` the controller} to the mode
    /// (`0C90` st122), and `13C0`'s `0C8F` answers with `0687` {`03A1` the
    /// spawn point, `03D9` null}. #940e isn't the pick yet (rid3 true), so
    /// #940e = #12511 and StateHero st0 begins (an assumed plain state). The
    /// next `0687` (a respawn's) finds the same hero (rid3 false): rid61 →
    /// node 4 revives the possessed body there (an assumed no-op), then
    /// StateHero begins again. The server makes the body itself in both
    /// cases, and the frames still project.
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn the_mode_s_respawn_hand_off_runs_with_no_gap() {
        use crate::codecs::CodecTable;
        use crate::snapshot::{SnapshotEncoder, View};
        let codecs = CodecTable::client();
        let projects = |script: &ControllerScript| {
            let snapshot = script.snapshot().unwrap();
            assert!(
                snapshot.initialization_complete(),
                "{:?}",
                snapshot.diagnostics
            );
            let encoder = SnapshotEncoder::new(script.graphs(), &codecs);
            let projected = encoder.project(snapshot, View::Owner).unwrap();
            encoder.owner_full(&projected, 1234, 16).unwrap();
        };
        let assumed = |script: &ControllerScript, class: &str| {
            script
                .snapshot()
                .unwrap()
                .assumptions
                .iter()
                .any(|assumption| assumption.class == class)
        };
        let mut script = start(RANGE);
        script.advance(10).unwrap();
        script
            .hero_select(20, HeroSelectRequest::OpenOrClose(true))
            .unwrap();
        script
            .hero_select(30, HeroSelectRequest::Pick(SOLDIER))
            .unwrap();
        let request = Variables::from([(0x221, Value::Entity(CONTROLLER))]);
        assert!(script.take_messages().iter().any(|message| {
            (
                message.message & 0xffff,
                message.target,
                &message.parameters,
            ) == (0x0685, GAME_MODE_ENTITY, &request)
        }));
        script.possessed(BodyPossession::same(Some(0x20)), SOLDIER);
        script.hero_ready(30).unwrap();
        let spawn = Variables::from([(0x3a1, Value::Entity(0x8000_0254)), (0x3d9, Value::Null)]);
        script.receive(RESPAWN_HERE, spawn.clone()).unwrap();
        assert!(assumed(&script, "STUStatescriptStateHero"));
        assert!(!assumed(&script, "STU_621AF478"));
        projects(&script);
        script.receive(RESPAWN_HERE, spawn).unwrap();
        assert!(assumed(&script, "STU_621AF478"));
        // A same-hero respawn does not release the native notification:
        // st17 still holds the selected hero and st71 still holds one send.
        assert_eq!(
            script.snapshot().unwrap().instances[&1]
                .variables
                .get(&8738),
            Some(&Value::Asset(SOLDIER))
        );
        assert_eq!(
            script.snapshot().unwrap().instances[&script.screen().unwrap()].states[&71]
                .tracked
                .len(),
            1
        );
        projects(&script);
    }

    /// `0C90` starts on the controller in the Practice Range and in a PvP
    /// mode with no gap the VM refuses: hero select (`288A` under st119,
    /// `288B` and `288D` under it) and, for a human owner, `0215` under
    /// st117. Its first message is `06FF` to the mode with the heroes the
    /// player may play (`03BE`) and his team (`008D`).
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn the_controller_graph_starts_hero_select_and_the_multikills() {
        for mode in [RANGE, ESCORT] {
            let mut script = start(mode);
            script.advance(10).unwrap();
            let snapshot = script.snapshot().unwrap();
            assert!(
                snapshot.initialization_complete(),
                "{mode:x}: {:?}",
                snapshot.diagnostics
            );
            let tree: Vec<_> = snapshot
                .instances
                .values()
                .map(|instance| (instance.graph, instance.parent))
                .collect();
            let parent = |graph| {
                snapshot
                    .instances
                    .iter()
                    .find(|(_, instance)| instance.graph == graph)
                    .map(|(&id, _)| id)
                    .unwrap()
            };
            for (graph, under, state) in [
                (0x288a, PVP_CONTROLLER, 119),
                (HERO_SELECT_SCREEN, 0x288a, 0),
                (0x288d, 0x288a, 1),
                (MULTIKILLS, PVP_CONTROLLER, 117),
            ] {
                assert!(
                    tree.contains(&(graph, Some((parent(under), state)))),
                    "{mode:x}: {graph:04X} in {tree:?}"
                );
            }
            let messages = script.take_messages();
            assert_eq!(
                messages,
                [GameMessage {
                    sender: CONTROLLER,
                    target: GAME_MODE_ENTITY,
                    message: 0x0240_0000_0000_06ff,
                    parameters: Variables::from([
                        (0x3be, Value::Array(vec![Value::Asset(SOLDIER)])),
                        (0x8d, Value::Integer(0)),
                    ]),
                }]
            );
        }
    }

    /// `0215`'s rule (rid14): each elimination adds 1 to #2023 and restarts
    /// st4's wait of #2036 = 2 s; kills 2 to 6 of a streak set #10122 to
    /// `058A` (double) to `058E` and pulse st21; kill 1 and kill 7 don't.
    /// The wait's end resets the count: a kill 125 ticks (2000 / 16 ms)
    /// after the last starts over, at 124 it still counts.
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn kills_within_two_seconds_of_each_other_pulse_the_announcer() {
        const WINDOW: u32 = (2000 / FRAME_MS) as u32;
        // A message after `advance(tick)` runs at the frame's last
        // millisecond, tick × 16 + 15: the pulse's clock.
        let pulsed = |tick: u32| u64::from(tick) * FRAME_MS + FRAME_MS - 1;
        let mut script = start(RANGE);
        let mut tick = 1000;
        script.eliminated(tick, 0x20, CONTROLLER | 1, true).unwrap();
        assert_eq!(script.multikill(), None);
        for (pulses, stimulus) in (1_u8..).zip(0x058a_u64..=0x058e) {
            tick += WINDOW - 1;
            script.eliminated(tick, 0x20, CONTROLLER | 1, true).unwrap();
            assert_eq!(
                script.multikill(),
                Some(Multikill {
                    pulses,
                    pulsed_ms: pulsed(tick),
                    stimulus: Some(0x0ee0_0000_0000_0000 | stimulus),
                }),
                "kill {}",
                pulses + 1
            );
        }
        // A seventh kill has no line: st21 keeps its count, #10122 is
        // cleared (rid72).
        let quiet = script.multikill().map(|pulse| Multikill {
            stimulus: None,
            ..pulse
        });
        tick += 1;
        script.eliminated(tick, 0x20, CONTROLLER | 1, true).unwrap();
        assert_eq!(script.multikill(), quiet, "the seventh kill has no line");
        assert_eq!(script.take_tracked_stats(), [], "the streak runs on");
        tick += WINDOW;
        script.eliminated(tick, 0x20, CONTROLLER | 1, true).unwrap();
        assert_eq!(script.multikill(), quiet, "a new streak's first kill");
        // The streak's wait ended at 7 kills (rid29: 3 or more): its
        // TrackStats count it, rid28 the streak's length into the two
        // "Multikill - Best" stats and rid27 one Multikill, for the owner.
        let stat = |index: u64| 0x0860_0000_0000_0000 | index;
        assert_eq!(
            script.take_tracked_stats(),
            [
                TrackedStat {
                    stats: vec![stat(0x0348), stat(0x0346)],
                    amount: 7.0,
                    targets: vec![CONTROLLER],
                },
                TrackedStat {
                    stats: vec![stat(0x0345)],
                    amount: 1.0,
                    targets: vec![CONTROLLER],
                },
            ]
        );
        tick += 1;
        script.eliminated(tick, 0x20, CONTROLLER | 1, true).unwrap();
        assert_eq!(
            script.multikill(),
            Some(Multikill {
                pulses: 6,
                pulsed_ms: pulsed(tick),
                stimulus: Some(0x0ee0_0000_0000_058a),
            })
        );
        assert!(script.snapshot().unwrap().initialization_complete());
    }

    /// `037F.025` to the controller: `0C90` rid220 keeps the old hero, the
    /// new one and the player in #4513/#4514/#4515 (the chat line's
    /// Watch), each switch replacing the last.
    #[test]
    #[ignore = "requires the derived 104319 graph bundle"]
    fn a_hero_switch_lands_in_the_controller_s_variables() {
        use lucy_content::heroes::ANA;
        for mode in [RANGE, ESCORT] {
            let mut script = start(mode);
            assert_eq!(script.hero_switch(), None);
            let first = script.hero_switched(20, SOLDIER, ANA, CONTROLLER).unwrap();
            assert_eq!(
                first,
                Some(HeroSwitch {
                    old: SOLDIER,
                    new: ANA,
                    player: CONTROLLER,
                }),
                "{mode:x}"
            );
            let back = script.hero_switched(30, ANA, SOLDIER, CONTROLLER).unwrap();
            assert_eq!(
                back,
                Some(HeroSwitch {
                    old: ANA,
                    new: SOLDIER,
                    player: CONTROLLER,
                })
            );
            // rid228 makes the new hero the pick, so `0C90` st21 broadcasts
            // `070B` with the hero's role (`STU_BE1161C0`, node 44): no gap.
            let gaps: Vec<_> = script
                .snapshot()
                .unwrap()
                .diagnostics
                .iter()
                .map(|diagnostic| (diagnostic.site.graph, diagnostic.site.node))
                .collect();
            assert!(gaps.is_empty(), "{mode:x}: {gaps:?}");
        }
    }
}
