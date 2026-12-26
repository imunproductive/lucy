//! Per-peer world delivery, including the owning player's body lifetime.

use std::{
    borrow::Borrow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    io,
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    body::{Birth, BodyCreate, BodyView, body_create, owner_pose},
    body_script::OwnerBodySpawn,
    bot_script::{BotEvent, BotViewContext, BotViews, SeenDelivery, SeenRocket},
    bots::BOT_RECORD_DELAY,
    combat::{
        Combat, DEAD, DeathCamera, KnockCredit, PlayerHit, PlayerTarget, PosedProjectile,
        PosedShot, RESPAWN_RETRY, Shooter, TargetRewind, credits_damage, hit_messages,
    },
    controller::ControllerFrame,
    egress::{
        DeliveryReport, FrameRecords, GameEgress, PacketDelivery, RecordSource, SendError,
        SentFrame,
    },
    mode_script::ModeRunner,
    mode_view::{ModeFrame, ModeView},
    notices::{NOTICE_GAP, Switch},
    others::{
        ObservedScript, ObserverActivity, ObserverCache, OtherDelivery, Others, PlayerView,
        RemoteBody, RemoteDeath, ShowContext, ShowOutput, ViewerReadiness,
    },
    placed_script::{MadeView, PlacedFrame, PlacedViews, ProjectedFrame},
    pools::FALLBACK_POOLS,
    projectile_flight::{FlightEnd, ProjectileFlight, ProjectileImpactCreation},
    projectiles::{
        FieldCopies, FieldDeliver, FieldDelivery, FiredProjectile, OwnerProjectiles,
        ProjectileActorKey, ProjectileDelivery, ProjectileEvent, ProjectileLeases, ProjectileToken,
        ServerCopies, ShotKey,
    },
    scene::{PlayerAppearance, Possession, body_filter, filter_component, player_team_bit},
    scene_assets::PreparedScene,
    spawned::ProjectileActorFlight,
    workshop::WorkshopView,
};
use lucy_content::{
    hero_settings::{HeroSetting, HeroSettings, SENT_SETTINGS, SettingDefault, script_settings},
    heroes::{ANA, DOOMFIST, GENJI, Hero, REINHARDT, SOLDIER, WIDOWMAKER, ZARYA},
    parameters::{ClientGameMessage, HeroSelectRequest, OPEN_OR_CLOSE, PICK_HERO, ParameterValue},
};
use lucy_core::tick::{MAX_LEASE_FRAME, TICK_PERIOD};
use lucy_physics::{
    contact::{cache::CapsulePose, triangle::SKIN},
    mover::correction::CorrectionHistory,
    mover::kinematics::{
        HOLD_INPUT_FRAMES, Poses, held, neutral, poses as kinematics_poses, repeated,
    },
    mover::modifiers::MovementModifiers,
    mover::{MoveEnd, MoveKey, Mover},
};
use lucy_script::controller::{
    ControllerScript, DUMMY_BOT, HeroSelectRequest as SelectRequest, HeroSelectState, HeroSwitch,
};
use lucy_script::{
    ai_definitions::AiControl,
    graph::GraphStore,
    mode::EVERY_ENTITY,
    placed::{DummyChange, NextDummy},
    snapshot::{ProjectedSnapshot, ProjectionCache, SnapshotEncoder, View},
    stream::{BodyStream, ChangeKey, DeltaKind, ScriptChunk},
    timeline::FRAME_MS,
    vitals::{Death, Vitals},
    vm::{
        AssistLink, AuraChange, BodyEffects, BodyMove, BodyRole, DAMAGE_DEALT, DAMAGE_TAKEN,
        EnvironmentCredit, GameMessage, HEALING_DEALT, HEALING_TAKEN, Knockback, MessageEnd,
        ModelAttachment, Motion, MoveRequest, ParentWrite, Pickup, PlayRequest, RaisedCriteria,
        Revision, Scaled, ScopeChange, ScopeSource, Snapshot, Surroundings, TargetCandidate,
        TrackedStat, combat_scale,
    },
    voice_lines::{VoiceLine, is_death_cry},
    weapons::DamageTags,
    wire::{Value as ScriptValue, Variables},
};
use lucy_wire::{
    combat_messages::CombatNotice,
    commands::{Command, CommandQueue, FRAME_HALF, SUBFRAME, frame_distance},
    entity::{
        CLOCK_FASTER, CLOCK_SLOWER, CLOCK_STRONGER, Component as WorldComponent, Create,
        EntityUpdate, GAME_MODE_ENTITY, MapBits, Movement, Operation, SkinTheme,
    },
    link::delivery,
    messages::Message,
};
use parts::{Part, PartOutcome, Parts};

pub(crate) const BODY_REUSE_DELAY: Duration = Duration::from_secs(30);
// Resource bound for this worker. The reference keeps 64 predicted states and
// 32 commands. A farther-ahead command can be retried once the clock catches up.
const MAX_INPUT_LEAD: u32 = 96;
// Several retransmit windows fit before a peer exhausts this queue. One final
// leave marker may follow the accepted prefix when the cap is reached.
pub const MAX_PENDING_INPUT: usize = 256;
// BodyScript.command retains this many intermediate VM frames before its
// requested frame. The first held frame runs even across a larger gap.
const MAX_SCRIPT_TAIL: u32 = 256;

// The server's input buffer (GDC 2017, Ford, "Overwatch Gameplay
// Architecture and Netcode" 30:50; Developer Update "Let's Talk Netcode"
// 2016, 11:47): each tick runs one command of a player, the next in frame
// order, from a small buffer that the client keeps fed. Retail's target
// for a steady stream was one command buffered: the client led by half the
// round trip plus one frame, so the command of the next tick is in hand
// when a tick runs its own, and a datagram up to a tick late runs on time.
const BUFFER_TARGET: usize = 1;
// Before mid-2016 retail let up to 4 commands wait (~48 ms). Beyond that a
// tick runs the oldest at once.
const MAX_BUFFERED: usize = 4;
// Retail's client shrank and grew its lead by dilating its 16 ms frame
// (15.2 ms, Ford) when the server asked (the ch3 clock flags,
// [`clock_flags`]). The server also keeps its buffer from its side: a
// buffer above the target for this many ticks in a row runs one command
// more, and one below it while the client sends waits a tick (assumption).
const DRAIN_TICKS: u32 = 20;
// A dry buffer waits this many ticks in a row for the client's next frame
// before it repeats his last input. A datagram a few frames late, or lost
// (the next carries every command since ack − 1), then runs its frames as
// the client made them; 4 frames (64 ms) is the buffer retail allowed
// before mid-2016. In the debugger runs of 2026-11-19 about half of the
// dry spells were shorter (OwnerPrediction.md "DayLatePress"); a longer
// silence is a client stall, and his body goes on with his last input for
// the others (retail), for `MAX_REPEATS` frames.
const MAX_WAIT: u32 = MAX_BUFFERED as u32;
// Past the wait a dry tick repeats the client's newest input for at most
// this many frames since his last datagram with commands, however far
// behind the frames run that input is; later dry ticks run a neutral frame
// (no button, no movement key, his aim), so a silent body still simulates
// (gravity, a fall, its timers) but stops walking and firing. Retail
// duplicated the last input to bridge the gap until the client, told to
// run faster, refilled the buffer (GDC 2017, Ford 30:50, GDC-Netcode.md
// §1); Ford gives no count. A stalling client (a loaded PC, 27 fps) goes
// silent for 150-450 ms at a time with his keys held, then sends every
// frame of the stall late, and falls 30 frames and more behind the frames
// run; the 4 repeats this rule had stopped his body in those stalls where
// his client walked on (MapEntities.md "Console slide divergence
// (MapAnim)", sessions c2, st1, st2). The wait and the repeats together
// hold his input 0.5 s, the mover's own horizon for a held input
// (`HOLD_INPUT_FRAMES`).
const MAX_REPEATS: u32 = HOLD_INPUT_FRAMES - MAX_WAIT;

/// The ch3 clock flags for a client whose command frames came `lead` frames
/// ahead of the server's last tick when they first arrived (the latest of
/// them since the last tick: `InputQueue::commands`). They move his clock
/// toward the lead that puts the next tick's command and one more
/// ([`BUFFER_TARGET`]) in hand before the next tick runs, `lead` 2: faster
/// with less, four times as much again when the next tick's own came late
/// (0 or less); slower with more, four times as much again two frames or
/// more over. A client that sends in bursts (a stalling PC, the debugger)
/// is sped up until even a burst's oldest new frame comes in time, as
/// retail's client dilated time when its input was lost (Ford 30:50); one
/// that leads by more than he needs is slowed.
///
/// Retail's server "measures how early or late each command frame arrives
/// and tells the client" (GDC-Netcode.md §1): the lead, not the buffer's
/// depth. The depth can't show it: a burst runs all but [`MAX_BUFFERED`]
/// at once and a dry tick waits, so a client 11 frames ahead kept 1-4
/// commands in hand and got "slower" or nothing, while every dry tick after
/// a stall asked for "faster × 4" (refs/reports/Latency.md §6). His clock
/// also jumps ahead on its own: at each spawn (his entity's create,
/// `0x7FF78969C360` → `0x7FF7896D1400`) and whenever the packet frame passes
/// it (the ch3 handler `0x7FF7896DADD0`; a frame over 150 ms advances it by
/// 150 ms only, `0x7FF789AC7140`), it restarts at the newest packet frame
/// plus his link's smoothed round trip in frames (`0x7FF7894A6960`,
/// connection +0x118, at most 16). Right after the map loads that round
/// trip still holds the loading's stalls, so his first spawn could start up
/// to 16 frames (256 ms) ahead (10.9 in one run), and the old flags pulled
/// him in by 0.2 frames a second. The client scales each frame's time by
/// `1 ∓ k` (k = 0.625 %) and by `1 ∓ 4k` again with [`CLOCK_STRONGER`]
/// (`0x7FF789D28B10`): 0.39 or 1.9 frames a second.
fn clock_flags(lead: i32) -> u8 {
    let target = BUFFER_TARGET as i32 + 1;
    match lead {
        lead if lead <= 0 => CLOCK_FASTER | CLOCK_STRONGER,
        lead if lead < target => CLOCK_FASTER,
        lead if lead > target + 1 => CLOCK_SLOWER | CLOCK_STRONGER,
        lead if lead > target => CLOCK_SLOWER,
        _ => 0,
    }
}

/// correction.py `HEROES`: the heroes whose owner gets his body's state
/// (owner corrections): the ones whose movement the server's mover follows.
/// Python had Soldier: 76 alone. Ana is beyond it (2026-11-12): no ability
/// of hers moves her, and her scoped walk (`01C7` st49 takes the speed down
/// by `#23184`, which `0B94` st77 sets to 0.65 while the zoom `#169` is
/// full) runs at the reference's speeds on the reference's frames, the same
/// with and without her corrections. With corrections her scoped walk
/// stopped in the game while her owner frames sent `#23184` as its stacked
/// value with its binding to st77 (`#23184e + 0.65`), which her client
/// (inferred, not traced) counts twice: 1.3, a speed scalar below 0. They
/// send its own value now (`SnapshotEncoder` `project_variables`). Without corrections, any other difference between
/// her client's body and the server's lasted until she died, and her shots
/// left from the wrong place. Widowmaker is corrected since her movement
/// state carries her Grappling Hook's pull (`005A` st1, a `MoveTo`): flag
/// 0x10 and the pull's record, with its air ticks as the lateral count
/// (`lucy_physics::mover::move_to`). Before (2026-11-19, `Grapple.md`
/// "DayGrapple6") each correction during a pull made her client's replay
/// begin its mover behaviour again (`0x7FF789B53CC0`, about 30 times in
/// one pull: checkpoint at the feet, lateral count 0) while the server's
/// run kept its own, so her client drifted from the server's body (0.12 to
/// 0.5 m) and was pulled back. A ledge pull whose navigation path her
/// client finds (`STU_1F5ED928`) would still pull her back. Doomfist is
/// corrected since 2026-11-21 (DoomfistMoves15, refs report Doomfist.md
/// §23): his abilities' movement matched his client's frame for frame, but
/// without corrections whatever moved his client off the server's body
/// stayed (a client stall, a slam leap his client applied twice after a
/// rollback, a corner contact turning a few millimetres into a metre);
/// Practice Range runs ended 0.7-1.5 m off uncorrected and at 0.000 m
/// corrected. His Rocket Punch's dash is server-only (`0D06` st42), so his
/// client follows it from these records. Genji is corrected now that his
/// graph-driven jumps, wall/ledge motion and character-collision modifier
/// run on the server. Reinhardt is corrected since 2026-12-05
/// (ReinhardtMove, refs report ReinhardtMove.md): his barrier's pitch
/// limit (`0095`'s ChaseVar #502 over the ground drop, cast from his model
/// above the step spring), the view limits that hold his yaw while he
/// fires behind it, mods 25 and 26 and his Charge's states run on the
/// server; uncorrected, his server body stayed metres from his client
/// after a contact only one side met. Zarya is corrected since 2026-12-12
/// (ZaryaBarrier): no graph of hers moves her body beyond the mover's
/// walking and jumping; walking, jumping, firing and raising her barrier
/// in a Workshop scenario had no accepted correction of 307 (refs report
/// BarrierHeroes.md "ZaryaBarrier"). A zero correction-gate return
/// without an owner record is not a prediction comparison. Other heroes
/// stay out until the server runs all of their movement
/// (`docs/notes/behavior.md`, "Owner corrections"); they get their body's
/// records only in windows ([`server_shows_owner_movement`]).
const CORRECTED_HEROES: [u64; 7] = [SOLDIER, ANA, WIDOWMAKER, DOOMFIST, GENJI, REINHARDT, ZARYA];

/// How long an uncorrected hero's owner still gets his body's records after
/// the movement that needed them (upstream `SERVER_MOTION_TAIL_US`,
/// leafall903/ORPHEUS (MIT) 6bb305e9): his client needs one to take the end
/// of the movement, and the state's end can still change it.
const RECORD_TAIL_MS: u32 = 250;
/// A step of one body past this (three ticks) is logged with its parts:
/// the whole match waits for it.
pub(crate) const SLOW_STEP: Duration = Duration::from_millis(50);

/// Whether the owner's kept movement needs the server's current poses.
/// The native camera registration draws from those poses while active
/// (`0x7FF7898C0EF0`, Doomfist.md §2), so it requires records.
///
/// [INFERENCE: server delivery policy] An authored movement-input setter
/// also primes that stream before a camera can select it. This follows the
/// actual modifier projection, not a hero, ability flag, graph membership
/// or guessed timer: Charge's fire-and-forget ability already has no running
/// flag while its authored wind-up still replaces movement input.
///
/// A movement recorder (`STU_CF950CB5`, Recall's `001A` st4) samples the
/// movement time of component 28, which his client's prediction does not
/// advance: without records Recall has no path to go back along
/// (TracerMovement.md). Its rewind (`STU_41B3FC2B`, st0), which begins in
/// the frame the recorder ends, writes only that component on his client:
/// his predicted mover follows the records, and shows again when the
/// rewind ends. Without them it stood still, and the view jumped back to
/// it. A teleport (`STU_746F8777`, Sombra's `0C19` st8/st61) writes only
/// that component too (its event 1, `0x7FF7897F46B0`): without records she
/// stood where she had been once the camera's flight was over.
pub(crate) fn server_shows_owner_movement(
    snapshot: &Snapshot,
    graphs: &GraphStore,
    modifiers: Option<&lucy_physics::mover::modifiers::MovementModifiers>,
) -> bool {
    use lucy_physics::mover::modifiers::Modifier;
    if modifiers.is_some_and(|modifiers| modifiers.scalars.values().any(Modifier::replaces_input)) {
        return true;
    }
    const READERS: [&str; 4] = [
        "STU_4773DA56",
        "STU_CF950CB5",
        "STU_41B3FC2B",
        "STU_746F8777",
    ];
    snapshot.instances.values().any(|instance| {
        let Some(graph) = graphs.graph(instance.graph) else {
            return false;
        };
        instance
            .states
            .iter()
            .filter(|(_, state)| state.active)
            .any(|(&raw, _)| {
                graph
                    .state(usize::from(raw))
                    .is_some_and(|node| READERS.contains(&node.class.as_str()))
            })
    })
}

/// `0013.025`: the entity is revived (the bots' reset, [`lucy_script::bot::RESET`]).
const REVIVED: u64 = lucy_script::bot::RESET;
/// `0013.025`'s `00C6` (`01CA`'s #2227): on for a new life.
const REVIVED_RESPAWN: u32 = 0x00c6;
/// `0685.025`: the mode body script `0C8E` (rid2/rid78) tells the mode a
/// dead body's respawn count ended (`0221` its controller, `03D9` the
/// respawn camera's #22241).
pub const RESPAWN_READY: u64 = 0x0240_0000_0000_0685;
/// `002D.025` {`0029` an identifier}: the game's identifier, which `01C7`
/// rid32 keeps in #59 and tests for #1928e.
const GAME_IDENTIFIER: u64 = 0x0240_0000_0000_002d;
/// `080D.025` to a player's controller: the heroes he may pick, in
/// `0458.026` (`0C90` st65 → #10489).
const ALLOWED_HEROES: u64 = 0x0240_0000_0000_080d;
const ALLOWED_HEROES_LIST: u32 = 0x0458;
/// `06FD.025` held by the mode graph to every entity: the bodies' `0C8E`
/// st2 takes the respawn seconds (`00B7`) from it.
const RESPAWN_MESSAGE: u64 = 0x0240_0000_0000_06fd;

/// Whether a living body of team `other` blocks the moves of a body of
/// `team` (the server's mover then takes its capsule,
/// [`WorldDelivery::set_blockers`]): an enemy's does, an ally's does not,
/// and in a free-for-all everyone is an enemy, as combat counts them. Retail
/// OW1: "you can clip through other allies ... However, you cannot clip
/// through enemies" (Furious Paul's Overwatch mechanics guide, 2017);
/// upstream's server leaves allies out the same way (leafall903/ORPHEUS
/// (MIT) `mccree.py` `_npc_peer_contacts`). A dead body blocks nobody. The
/// client does the same: its mover's {category, mask} (`0x7FF789B463F0`)
/// takes mask 0x1499 (both team categories 8 and 16) and clears its own
/// team's bit when component 31's byte `+0x14DF` is 0 (which
/// `STU_6CC90892` clears while active) or its protected byte `+0x14DA`
/// says so; team index 4 (free-for-all) keeps both bits (PlayerHurt.md,
/// "Client tools pass 2 (2026-11-16)"). Which of the two bytes is set for
/// a player's mover in a match is not read. A body whose mover holds mod 25
/// (`both_teams`, [`lucy_physics::mover::Mover::blocks_both_teams`]: the
/// category word is 24 then, both teams' bits) meets an ally's mask too, so
/// it blocks everyone: Reinhardt carrying a pinned enemy in his Charge.
pub fn blocks(free_for_all: bool, team: u8, other: u8, both_teams: bool) -> bool {
    free_for_all || team != other || both_teams
}

/// A capsule that blocks a player's body ([`blocks`]): another player's
/// body, or a training bot's (`bot`, its entity), which blocks only the
/// commands his client made with the bot drawn
/// ([`WorldDelivery::bot_shown`]): before, his client predicted his body
/// through the place where the server already had it (a respawned bot),
/// and his body stuck where his screen showed nothing (upstream 2ece33ce,
/// leafall903/ORPHEUS (MIT)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Blocker {
    pub capsule: CapsulePose,
    pub bot: Option<u32>,
}

/// The capsules that block the body of a player of `team` ([`blocks`]),
/// where they are now: the other players' living bodies (`others`, each
/// with his team) and the living training bots.
pub fn blockers<'a>(
    scene: &PreparedScene,
    team: u8,
    others: impl IntoIterator<Item = (u8, &'a WorldDelivery)>,
) -> Vec<Blocker> {
    let free_for_all = scene.map().free_for_all;
    // A training bot's graphs never hold mod 25 (only `007D` and `0F3D`
    // do): it blocks as an enemy.
    let enemy = |other| blocks(free_for_all, team, other, false);
    let bots = scene
        .bot_capsules()
        .filter(|&(other, _, _)| enemy(other))
        .map(|(_, entity, capsule)| Blocker {
            capsule,
            bot: Some(entity),
        });
    others
        .into_iter()
        .filter(|&(other, world)| blocks(free_for_all, team, other, world.blocks_both_teams()))
        .filter_map(|(_, world)| world.body_capsule())
        .map(|capsule| Blocker { capsule, bot: None })
        .chain(bots)
        .collect()
}

/// Whether two upright capsules touch: their segments no farther apart
/// than their radii and twice the contact skin
/// (`lucy_physics::contact::triangle::SKIN`, the gap within which the
/// mover's contacts hold a body; twice, for rounding).
fn touching(one: CapsulePose, other: CapsulePose) -> bool {
    let flat = f64::from(one.position[0] - other.position[0])
        .hypot(f64::from(one.position[2] - other.position[2]));
    let span = |capsule: CapsulePose| {
        let low = f64::from(capsule.position[1] + capsule.radius);
        (low, low.max(f64::from(capsule.position[1] + capsule.top)))
    };
    let ((low, high), (other_low, other_high)) = (span(one), span(other));
    let rise = (other_low - high).max(low - other_high).max(0.0);
    flat.hypot(rise) <= f64::from(one.radius + other.radius + 2.0 * SKIN)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct BodyId {
    pub(crate) entity: u32,
    pub(crate) generation: u64,
}

#[derive(Clone, Copy)]
struct Body {
    id: BodyId,
    hero: u64,
    definition: u64,
    birth: Birth,
    /// Explicit component123 resource in this lifetime's birth create.
    hero_resource: Option<u64>,
    /// Frozen full creation word, used when there is no native VM.
    filter: u64,
    skin: SkinTheme,
    /// The filter bit of the player's team (`scene::player_team_bit`).
    team_bit: u64,
}

/// A running owner VM and the authored data used to encode its snapshots.
/// A supported modifier projection is required before the mover can correct
/// the owner's prediction, even if the current set of modifiers is empty.
pub trait OwnerBodyRuntime: Send {
    fn snapshot(&self) -> Option<&Snapshot>;
    fn encoder(&self) -> SnapshotEncoder<'_>;
    fn advance(&mut self, command: Command, mover: &Mover, step: BodyStep) -> io::Result<()>;
    fn frame_ms(&self) -> u32;

    fn vitals(&self) -> Option<&Vitals> {
        None
    }

    /// The body's live model store for this command frame; None: the
    /// definition's rest store.
    fn model_frames(&self) -> Option<Arc<lucy_script::expr::ModelFrames>> {
        None
    }

    /// The pose shots at this command frame meet
    /// ([`crate::model_pose::hit`]); None: the static shapes.
    fn hit_pose(&self) -> Option<&Arc<crate::model_pose::hit::HitPose>> {
        None
    }

    /// The native component26 word when this runtime owns one.
    fn filter_word(&self) -> Option<u64> {
        None
    }

    /// The body's canonical native eye point, including its live stance
    /// and graph-owned eye offsets. None when this runtime cannot provide it.
    fn eye_position(&self) -> Option<[f64; 3]> {
        None
    }

    /// New health revisions supersede older ones, including any slot clears.
    fn take_health_update(&mut self) -> Option<WorldComponent> {
        None
    }

    /// The body's target tags component (76), when its states added or
    /// suppressed a tag or stopped doing so since the last call.
    fn take_target_tags_update(&mut self) -> Option<WorldComponent> {
        None
    }

    fn projectile_leases(&self) -> Option<&ProjectileLeases> {
        None
    }

    fn movement_modifiers(&self) -> Option<&MovementModifiers> {
        None
    }

    /// Whether the body's statescript moves it in a way only the server's
    /// records show its owner now ([`server_shows_owner_movement`]).
    fn owner_needs_records(&self) -> bool {
        false
    }

    fn take_shots(&mut self, _command: Option<Command>, _mover: &Mover) -> Vec<PosedShot> {
        Vec::new()
    }

    fn passes_weapon_filter(
        &mut self,
        _shot: &lucy_script::vm::ShotEvent,
        _path: lucy_script::weapons::HitFilterPath,
        _candidate: u32,
    ) -> bool {
        false
    }

    /// What other clients must get at once of this body's statescript
    /// (observers.py `_activity`). None: every send frame may carry a delta.
    fn observer_activity(&self) -> Option<ObserverActivity> {
        None
    }

    /// The body's pools, for damage and healing (combat.py `Vitals`).
    fn vitals_mut(&mut self) -> Option<&mut Vitals> {
        None
    }

    /// The pools changed outside the VM: the owner's health variables follow
    /// them, and a body with none left is dead to its own script
    /// (driver.py `BodyScript.set_health`).
    fn health_changed(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// A native revival places the mover before its health/death watches
    /// and revive-message actions run. Their position/heading reads must
    /// see that pose, not the corpse's last scripted command.
    fn placed(&mut self, _pose: Movement) -> io::Result<()> {
        Ok(())
    }

    /// An aura comes on the body or goes off it (`vm/auras.rs` in
    /// `lucy_script`): a hit's, or an ApplyAura's.
    fn change_aura(&mut self, _change: &AuraChange) -> io::Result<()> {
        Ok(())
    }

    /// The aura changes the body's ApplyAura states made since the last
    /// call, for the match to hand to their targets.
    fn take_aura_changes(&mut self) -> Vec<AuraChange> {
        Vec::new()
    }

    /// A scope instance opened or closed on the body (`vm/scopes.rs` in
    /// `lucy_script`; the Training Partner console's scope 12): the
    /// instance opened.
    fn change_scope(&mut self, _change: &ScopeChange) -> io::Result<Option<u16>> {
        Ok(None)
    }

    /// Another graph set the cooldown of the body's ability on logical
    /// button `button` (the Workshop's Set Ability Cooldown,
    /// `lucy_script::vm::Component::set_ability_cooldown`).
    fn set_ability_cooldown(&mut self, _button: i64, _value: f64) -> io::Result<()> {
        Ok(())
    }

    /// The cooldown left on the body's ability on logical button `button`
    /// (the Workshop's Ability Cooldown); 0 without one.
    fn ability_cooldown(&self, _button: i64) -> f64 {
        0.0
    }

    /// The body's entity variable `id` as its script holds it now, a
    /// stacked value included (for the controller's graphs that read it,
    /// `ControllerScript::sync_body_variables`); null without one.
    fn entity_variable(&self, _id: u32) -> ScriptValue {
        ScriptValue::Null
    }

    /// The scope instances the body's scope states opened or closed on
    /// their targets since the last call (the console's scope 197 from
    /// scope 12, on a re-picked dummy), for the match.
    fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        Vec::new()
    }

    /// The match opened the scope instance `instance` on `target` for the
    /// body's scope state `source`.
    fn scope_opened(&mut self, _source: ScopeSource, _target: u32, _instance: u16) {}

    /// The graphs the body's ability graphs played on other bodies since
    /// the last call (Rocket Punch's `0D07` on its victims), for the match
    /// to play in their scripts ([`Self::play_script`]).
    fn take_play_requests(&mut self) -> Vec<PlayRequest> {
        Vec::new()
    }

    fn take_entity_changes(&mut self) -> Vec<lucy_script::player::EntityChange> {
        Vec::new()
    }

    fn take_possession_changes(&mut self) -> Vec<lucy_script::vm::PossessionChange> {
        Vec::new()
    }

    fn set_possession_bodies(
        &mut self,
        _bodies: lucy_script::expr::BodyPossession,
    ) -> io::Result<()> {
        Ok(())
    }

    /// Another body's graph played `request.graph` on this body: played
    /// in its script. False: it plays none.
    fn play_script(&mut self, _request: &PlayRequest) -> io::Result<bool> {
        Ok(false)
    }

    /// Physical actor birth feedback on the volley's frame, after its real
    /// membership is visible and before any dependent command advances.
    fn publish_projectile_output(
        &mut self,
        _shot: lucy_script::vm::ShotEvent,
        _entity: u32,
    ) -> io::Result<bool> {
        Err(io::Error::other(
            "body runtime does not support native projectile outputs",
        ))
    }

    /// Whether `shot`'s volley writes its actor to an `m_505472EF` output:
    /// the command drain then pauses until the room publishes it.
    fn projectile_output_due(&self, _shot: &lucy_script::vm::ShotEvent) -> bool {
        false
    }

    /// The knockbacks the body's graphs reported since the last call
    /// (`STU_AFBB59E9`, `lucy_script::vm::Knockback`).
    fn take_knockbacks(&mut self) -> Vec<Knockback> {
        Vec::new()
    }

    /// Body placements requested by this body's graphs, for the room to route.
    fn take_body_moves(&mut self) -> Vec<BodyMove> {
        Vec::new()
    }

    /// The variables the body's scope instances set in their scope states'
    /// instances since the last call (`STU_D49BBD03`), for the match.
    fn take_parent_writes(&mut self) -> Vec<ParentWrite> {
        Vec::new()
    }

    /// The player and body the next dummy bot the body's graphs make gets
    /// (the console's scope 12 on a re-pick); none: they make none.
    fn set_next_dummy(&mut self, _next: Option<NextDummy>) {}

    /// The dummy bots the body's graphs made or removed since the last
    /// call, for the match.
    fn take_dummy_changes(&mut self) -> Vec<DummyChange> {
        Vec::new()
    }

    /// The statuses and combat modifiers the body's states hold.
    fn effects(&self) -> Option<&BodyEffects> {
        None
    }

    /// What the body's states hang it on (`STU_72DDE005`).
    fn attachment(&self) -> Option<ModelAttachment> {
        None
    }

    /// What a health change of `kind` with `tags` on the body, with
    /// `other` its attacker or healer, becomes (`BodyEffects::scale`): the
    /// modifiers its states hold. A runtime that can't test a party filter
    /// on `other` leaves out the modifiers that have one.
    fn combat_scale(&mut self, kind: u64, tags: &mut DamageTags, _other: u32) -> Scaled {
        let own = self.effects().into_iter().flat_map(BodyEffects::modifiers);
        combat_scale(own, kind, tags, &[])
    }

    /// The assist credits the body's states hold now, the lingering ones
    /// included (`lucy_script::vm` [`AssistLink`]).
    fn assists(&self) -> Vec<AssistLink> {
        Vec::new()
    }

    /// A game message from another entity (`sender`; 0: none known), run
    /// now (match.py `deliver_body_messages`, combat.py `_died`). Returns
    /// how many entries took it.
    fn receive_message(
        &mut self,
        _sender: u32,
        _message: u64,
        _parameters: Variables,
    ) -> io::Result<usize> {
        Ok(0)
    }

    /// A persistent sender (`sender`) let its message go for the body: its
    /// receiving states that held it go back to idle, now.
    fn end_message(&mut self, _sender: u32, _message: u64) -> io::Result<()> {
        Ok(())
    }

    /// The game messages the body sent other entities since the last call.
    fn take_messages(&mut self) -> Vec<GameMessage> {
        Vec::new()
    }

    /// The ends of the body's persistent sends to other entities since the
    /// last call ([`crate::messages::deliver`]).
    fn take_message_ends(&mut self) -> Vec<MessageEnd> {
        Vec::new()
    }

    /// The body's persistent sends' new parameters since the last call
    /// ([`crate::messages::deliver_updates`]).
    fn take_message_updates(&mut self) -> Vec<GameMessage> {
        Vec::new()
    }

    /// The ends of the persistent sends the body's graphs hold now: what
    /// goes when its script stops.
    fn held_sends(&self) -> Vec<MessageEnd> {
        Vec::new()
    }

    /// Whether the body's graphs revived it since the last call (`0C8E`'s
    /// `STU_621AF478` on the Workshop's Resurrect).
    fn take_revive(&mut self) -> bool {
        false
    }

    /// The authored target tags of the body the player just eliminated,
    /// which the body's graphs test when they take `0093.025`.
    fn set_victim_tags(&mut self, _victim: u32, _tags: BTreeSet<u64>) {}

    /// The criteria the body's graphs raised on it or its controller since
    /// the last call ([`lucy_script::voice_lines`]).
    fn take_criteria(&mut self) -> Vec<RaisedCriteria> {
        Vec::new()
    }

    /// The line the body says at world tick `tick` for a criteria its
    /// graphs raised ([`lucy_script::voice_lines`]).
    fn answer_criteria(&mut self, _raised: RaisedCriteria, _tick: u32) -> Option<VoiceLine> {
        None
    }

    /// The lines the body's voice stimulus states said since the last call
    /// ([`lucy_script::voice_lines`]).
    fn take_voices(&mut self) -> Vec<VoiceLine> {
        Vec::new()
    }

    /// The stats the body's graphs counted since the last call (TrackStat,
    /// TrackStatTime): the match adds them to its players' stats.
    fn take_tracked_stats(&mut self) -> Vec<TrackedStat> {
        Vec::new()
    }

    /// Who the body's graphs named its environment kill credits since the
    /// last call (`STU_545AB3B8`).
    fn take_environment_credits(&mut self) -> Vec<EnvironmentCredit> {
        Vec::new()
    }

    /// Hand native state rows to a committed posed tick, consuming expired
    /// end notifications only after delivery to the mover.
    fn take_move_requests(&mut self, _frame: u32) -> Vec<MoveRequest> {
        Vec::new()
    }

    /// A world-target move ended at this frame: the state finishes when the
    /// body arrived, else aborts (match.py `body_command`).
    fn finish_move(
        &mut self,
        _request: MoveRequest,
        _arrived: bool,
        _frame: u32,
    ) -> io::Result<()> {
        Ok(())
    }

    /// The dashes and rewinds the body's graphs began or ended since the
    /// last call, for the mover (Tracer's Blink and Recall).
    fn take_motions(&mut self) -> Vec<Motion> {
        Vec::new()
    }

    /// The bodies the body's target searches can find from now on
    /// (`Combat::target_candidates`).
    fn set_target_candidates(&mut self, _candidates: &[TargetCandidate]) {}

    /// What stands in the match beside the map and the bodies, for the
    /// body's waves over the ground (`lucy_script` `vm/wave_front.rs`).
    fn set_surroundings(&mut self, _surroundings: &Arc<Surroundings>) {}

    /// The pickups the map's placeables hold now (the health packs), for
    /// the body's search (`0033` st11, `lucy_script` `vm/pickups.rs`).
    fn set_pickups(&mut self, _pickups: &[Pickup]) {}

    /// The effective entity variables of other scripts in the match.
    fn set_map_variables(&mut self, _variables: &Arc<[(u32, Variables)]>) -> io::Result<()> {
        Ok(())
    }

    /// What the player has equipped on the communication wheel for the
    /// body's hero, which the wheel's graphs read (`STU_250DEABD`,
    /// `STU_DF7C7C63`, `STU_17B517B9`, `STU_2977339D`).
    fn set_cosmetics(&mut self, _cosmetics: lucy_script::wheel::Cosmetics) {}

    /// The death layer's parameters of the death message for a kill by the
    /// body `killer` ([`DeathCamera`]), as the body's world knows the
    /// killer and the body; none: the body runs no script that reads them.
    fn death_camera(&mut self, _killer: u32) -> Option<DeathCamera> {
        None
    }

    /// Where the player saw those bodies at `command`'s view, for the
    /// searches that rewind, before the body's script runs the command.
    fn see_targets(&mut self, _rewind: &TargetRewind<'_>, _command: &Command) {}

    /// Entity variables the server writes onto the body, which no graph
    /// writes from outside: the player's hero settings
    /// ([`hero_setting_variables`]) and the ultimate charge a respawn's new
    /// body keeps ([`WorldDelivery::respawn_due`]).
    fn set_entity_variables(&mut self, _variables: &Variables) -> io::Result<()> {
        Ok(())
    }

    /// Whether the body runs a mode body script that counts its respawn
    /// down and sends [`RESPAWN_READY`] to the mode when it ends (`0C8E`).
    fn counts_respawn(&self) -> bool {
        false
    }

    /// The match's overtime, which the body's mode script reads as the
    /// mode entity's #3392e.
    fn set_mode_overtime(&mut self, _overtime: bool) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BodyStep {
    Posed,
    UnposedBoundary,
    UnposedTimer,
}

#[derive(Clone, Copy)]
struct ProjectileBirth {
    hero: u64,
    owner: u32,
    team: i64,
}

struct PhysicalProjectile {
    token: Option<ProjectileToken>,
    shot: lucy_script::vm::ShotEvent,
    index: u8,
    entity: Option<u32>,
    flight: ProjectileFlight,
}

impl PhysicalProjectile {
    fn actor(&self, body: BodyId, birth: ProjectileBirth) -> Option<ProjectileActorFlight> {
        Some(ProjectileActorFlight {
            key: ProjectileActorKey {
                shot: (body, self.token?),
                index: self.index,
            },
            entity: self.entity?,
            definition: self.flight.definition()?,
            position: self.flight.position(),
            direction: self.flight.launch_direction(),
            creator: self.shot.creator,
            hero: birth.hero,
            owner: birth.owner,
            team: birth.team,
        })
    }
}

struct CompletedProjectile {
    actor: ProjectileActorFlight,
    shot: lucy_script::vm::ShotEvent,
}

struct BodyScript {
    id: BodyId,
    projectile_birth: ProjectileBirth,
    runtime: Box<dyn OwnerBodyRuntime>,
    stream: BodyStream<ProjectedSnapshot>,
    frame: u32,
    unsent_delta: Option<(u32, DeltaKind)>,
    corrections: Option<CorrectionHistory>,
    projectiles: Option<OwnerProjectiles>,
    /// One real flight per native projectile index; no zero-damage aim proxy.
    flights: Vec<PhysicalProjectile>,
    /// Normal completions remain visible through this tick's actor admission,
    /// including projectiles that hit during their very first physical step.
    completed_flights: Vec<CompletedProjectile>,
    completed_at: Option<u32>,
    /// The server projectiles fired so far ([`ProjectileToken::server`]).
    server_shots: u64,
    /// The projectiles fired since the match last took them, for the other
    /// clients (projectiles.py `fired`: `_show_others`).
    fired: Vec<FiredProjectile>,
    /// The buttons of the last command traced (`lucy::owner` at debug).
    traced_buttons: u32,
    /// The active states (instance, graph, state, activation) at the last
    /// frame traced (`lucy::pose` at debug).
    traced_states: BTreeSet<(u16, u32, u16, u16)>,
    /// The last command the body ran with a pose: the frames of a gap
    /// repeat it ([`ScriptGap`]).
    input: Option<Command>,
    /// The last owner projection, made again only when the script changed
    /// or a pulse or wheel action in it ran out.
    projection: Option<ProjectionCache>,
    /// What the other clients get of the script, shared between them.
    observers: ObserverCache,
    /// A volley of the last command authors its actor into `m_505472EF`:
    /// no later command runs until the room admits that actor and
    /// publishes it on the volley's own frame
    /// ([`WorldDelivery::release_projectile_outputs`]).
    output_birth: bool,
}

impl BodyScript {
    fn new(
        body: Body,
        frame: u32,
        runtime: Box<dyn OwnerBodyRuntime>,
        owner: u32,
        team: i64,
    ) -> io::Result<Self> {
        let snapshot = runtime
            .snapshot()
            .ok_or_else(|| invalid("body VM is unavailable"))?;
        if snapshot.entity != body.id.entity {
            return Err(invalid("body VM has the wrong entity"));
        }
        runtime
            .encoder()
            .project(snapshot, View::Owner)
            .map_err(invalid)?;
        let corrections = runtime.movement_modifiers().is_some().then(|| {
            if CORRECTED_HEROES.contains(&body.hero) {
                CorrectionHistory::new(body.id.entity, body.id.generation)
            } else {
                CorrectionHistory::windowed(body.id.entity, body.id.generation)
            }
        });
        let projectiles = runtime
            .projectile_leases()
            .filter(|leases| !leases.blocks().is_empty())
            .map(|leases| OwnerProjectiles::new(body.id.entity, leases.clone()));
        Ok(Self {
            id: body.id,
            projectile_birth: ProjectileBirth {
                hero: body.hero,
                owner,
                team,
            },
            completed_flights: Vec::new(),
            completed_at: None,
            runtime,
            stream: BodyStream::new(body.id.entity),
            frame,
            unsent_delta: None,
            corrections,
            projectiles,
            flights: Vec::new(),
            server_shots: 0,
            fired: Vec::new(),
            traced_buttons: 0,
            traced_states: BTreeSet::new(),
            input: None,
            projection: None,
            observers: ObserverCache::default(),
            output_birth: false,
        })
    }

    /// `lucy::pose` at debug: the body's movement after a command frame,
    /// and the states that began or ended in it (instance/graph/state#activation),
    /// to compare with the client's prediction frame by frame.
    fn trace_pose(&mut self, mover: &Mover, frame: u32) {
        if !tracing::enabled!(target: "lucy::pose", tracing::Level::DEBUG) {
            return;
        }
        let active: BTreeSet<_> = self
            .runtime
            .snapshot()
            .into_iter()
            .flat_map(|snapshot| {
                snapshot.instances.iter().flat_map(|(&id, instance)| {
                    instance
                        .states
                        .iter()
                        .filter(|(_, state)| state.active)
                        .map(move |(&raw, state)| (id, instance.graph, raw, state.activation))
                })
            })
            .collect();
        let name = |&(id, graph, raw, activation): &(u16, u32, u16, u16)| {
            format!("{id}/{graph:04X}/{raw}#{activation}")
        };
        let began: Vec<_> = active.difference(&self.traced_states).map(name).collect();
        let ended: Vec<_> = self.traced_states.difference(&active).map(name).collect();
        self.traced_states = active;
        let pose = mover.pose();
        // Widowmaker's Grappling Hook's outputs when a state changes: #59
        // (the switch), #431 (hook point), #433 (way), #434 (normal), #435
        // (hit).
        let hook: Vec<_> = (!began.is_empty() || !ended.is_empty())
            .then(|| self.runtime.snapshot())
            .flatten()
            .into_iter()
            .flat_map(|snapshot| snapshot.instances.values())
            .filter(|instance| instance.graph == 0x005a)
            .flat_map(|instance| {
                [59, 431, 433, 434, 435]
                    .into_iter()
                    .filter_map(|id| Some(format!("#{id}={:?}", instance.variables.get(&id)?)))
            })
            .collect();
        let record = mover.record();
        tracing::debug!(
            target: "lucy::pose",
            body = format_args!("{:08X}", self.id.entity),
            frame,
            position = ?pose.position,
            velocity = ?pose.velocity,
            flags = format_args!("{:#x}", pose.flags),
            parent = ?record.parent.map(|parent| (parent.entity, parent.node)),
            local = ?record.parent.map(|_| record.position),
            local_velocity = ?record.parent.map(|_| record.velocity),
            began = ?began,
            ended = ?ended,
            hook = ?hook,
            "owner pose"
        );
    }

    /// Open the finite owner-record window for movement the client cannot
    /// predict: an enemy body contact or an externally delivered push.
    /// Corrected heroes already send every frame. Contact prediction can
    /// differ because the client draws the other body behind the server's
    /// current position (upstream 5c007f26, leafall903/ORPHEUS (MIT)).
    fn external_motion(&mut self, frame: u32) {
        self.open_records(frame);
    }

    /// The server posed `frame` on input it guessed: a dry tick's repeat or
    /// neutral frame, or a frame his commands skipped (the mover's
    /// `pending_poses` hold his last input through it). Its
    /// owner gets his body's records from there for [`RECORD_TAIL_MS`] (an
    /// uncorrected hero's window). His client either never stepped that
    /// frame (a stalled client resumes past the frames it missed, and its
    /// mover skips them: game sessions `D:/Temp/cm/check/zarya1` 4820 →
    /// 4827, two steps for seven frames; `rein1` three frames, 0.26 m at a
    /// walk), or stepped it with his own input, which the guess may not
    /// be. Without a record the difference stayed for good, and contacts
    /// turned it into metres (refs report `CollisionMismatch.md`); where
    /// his client stepped what the server did, the record equals his
    /// prediction and he corrects nothing.
    fn ran_guessed_input(&mut self, frame: u32) {
        self.open_records(frame);
    }

    /// Its owner gets his body's records from `frame` for
    /// [`RECORD_TAIL_MS`] (a corrected hero gets them anyway).
    fn open_records(&mut self, frame: u32) {
        let tail = RECORD_TAIL_MS.div_ceil(self.runtime.frame_ms());
        if let Some(history) = &mut self.corrections {
            history.open(frame, frame.saturating_add(tail));
        }
    }

    /// One frame of the body's script, its searches that rewind seeing the
    /// bodies as `rewind` has them at the command's view. A dead body
    /// shoots only what its script still reports: the volleys that may fire
    /// while dead (Junkrat's Total Mayhem; `vm/volleys.rs`
    /// `report_volley`).
    fn advance(
        &mut self,
        mover: &mut Mover,
        command: Command,
        step: BodyStep,
        rewind: Option<&TargetRewind<'_>>,
    ) -> io::Result<Vec<PosedShot>> {
        if command.frame > self.frame {
            if let Some(rewind) = rewind {
                self.runtime.see_targets(rewind, &command);
            }
            self.runtime.advance(command, mover, step)?;
            self.frame = command.frame;
            if step == BodyStep::Posed {
                self.input = Some(command);
            }
            if command.buttons != self.traced_buttons {
                self.traced_buttons = command.buttons;
                tracing::debug!(
                    target: "lucy::owner",
                    body = format_args!("{:08X}", self.id.entity),
                    frame = command.frame,
                    buttons = format_args!("{:#x}", command.buttons),
                    step = ?step,
                    volleys = %self.volleys(),
                    "command buttons changed"
                );
            }
            self.trace_pose(mover, command.frame);
        }
        if !self
            .runtime
            .snapshot()
            .is_some_and(Snapshot::initialization_complete)
        {
            return Err(invalid("body VM reached an unsupported state"));
        }
        if step == BodyStep::UnposedTimer {
            // Combat discards the neutral interval's reports at its boundary.
            // Drain interior reports early so a long gap cannot fill the VM queue.
            self.runtime.take_shots(None, mover);
            return Ok(Vec::new());
        }
        if let Some(modifiers) = self.runtime.movement_modifiers() {
            mover.track(command.frame, modifiers);
        } else if self.corrections.is_some() {
            return Err(invalid("body VM lost its movement projection"));
        }
        if let Some(history) = self
            .corrections
            .as_mut()
            .filter(|_| step == BodyStep::Posed)
        {
            if self.runtime.owner_needs_records() {
                let tail = RECORD_TAIL_MS.div_ceil(self.runtime.frame_ms());
                history.open(command.frame, command.frame.saturating_add(tail));
            }
            history.record(mover.record());
        }
        let mut hits = Vec::new();
        let shots = self
            .runtime
            .take_shots((step == BodyStep::Posed).then_some(command), mover);
        for shot in shots {
            match shot {
                PosedShot::Projectile(shot) => self.launch_projectile(*shot),
                hit => hits.push(hit),
            }
        }
        Ok(hits)
    }

    /// One posed command of a living body: its graphs' held moves steer its
    /// mover and learn their ends, then the script takes the command and
    /// starts the motions it made.
    #[allow(clippy::type_complexity)]
    fn pose(
        &mut self,
        mover: &mut Mover,
        rays: &lucy_physics::collision::index::TriangleIndex,
        command: Command,
        dt: f64,
        rewind: Option<&TargetRewind<'_>>,
    ) -> Result<io::Result<Vec<PosedShot>>, lucy_physics::contact::hull::HullContactError> {
        // B4B1D0 visits every active row per hook, in native priority
        // order. A prior handled result is input to later handlers,
        // not permission to drop their graph states.
        let started = Instant::now();
        let requests = self.runtime.take_move_requests(command.frame);
        mover.step_pose_requests(
            rays,
            command,
            dt,
            requests
                .iter()
                .map(|request| lucy_physics::mover::BehaviourRequest {
                    key: MoveKey {
                        instance: request.instance,
                        raw_state: request.raw_state,
                        node_rid: request.node_rid,
                        activation: u32::from(request.activation),
                    },
                    priority: request.priority,
                    start_frame: Some(request.start_frame),
                    end_frame: request.end_frame,
                    params: &request.params,
                }),
        )?;
        let moved = Instant::now();
        let ended = mover.move_ends().iter().try_for_each(|(key, end)| {
            let request = requests
                .iter()
                .find(|request| {
                    request.instance == key.instance
                        && request.raw_state == key.raw_state
                        && request.node_rid == key.node_rid
                        && u32::from(request.activation) == key.activation
                })
                .expect("a native completion belongs to a held state");
            // Retired rows may still produce native hook results.
            // They must not finish a new activation in the same slot.
            if request.end_frame.is_some() {
                return Ok(());
            }
            self.runtime
                .finish_move(*request, *end == MoveEnd::Arrived, command.frame)
        });
        let advanced = ended.and_then(|()| self.advance(mover, command, BodyStep::Posed, rewind));
        if advanced.is_ok() {
            start_motions(mover, self.runtime.take_motions(), dt);
        }
        if started.elapsed() > SLOW_STEP {
            tracing::warn!(
                body = format_args!("{:08X}", self.id.entity),
                frame = command.frame,
                mover = ?moved - started,
                script = ?moved.elapsed(),
                "a body's step was slow"
            );
        }
        Ok(advanced)
    }

    /// Fly every physical index along its authored layout. A leased index
    /// names its original f/index entity; native/server ids are assigned once
    /// by the room before the complete volley launch fans out to viewers.
    fn launch_projectile(&mut self, projectile: PosedProjectile) {
        let bound = (projectile.ballistics.bound() / TICK_PERIOD.as_secs_f64()).ceil() as u32;
        let definition = projectile.ballistics.definition;
        let damaging = projectile.ballistics.damaging();
        tracing::debug!(
            target: "lucy::hits",
            "projectile volley of {:08X} at frame {}: from {:.3?} along {:.4?}, pellets {:.4?}",
            projectile.shot.entity,
            projectile.shot.frame,
            projectile.origin,
            projectile.direction,
            projectile.pellets
        );
        let token = match (&mut self.projectiles, definition) {
            (Some(projectiles), Some(definition)) if projectile.leased => if projectile.field {
                projectiles.admit_field(projectile.shot, definition, bound, projectile.feet)
            } else {
                projectiles.admit_volley(projectile.shot, definition, bound, projectile.projectiles)
            }
            .map(|token| (token, definition)),
            (_, Some(definition)) if projectile.server_shown => {
                self.server_shots += 1;
                Some((ProjectileToken::server(self.server_shots), definition))
            }
            _ => None,
        };
        // Reject a duplicate predicted shot before constructing any damaging
        // flight or capturing another native expiry burst.
        if token.is_none() && (projectile.leased || !damaging) {
            return;
        }
        // One authored direct force per victim per volley, shared by every
        // pellet flight of the shot (`crate::combat::DirectHitVolley`).
        let direct_volley = projectile
            .ballistics
            .direct
            .as_ref()
            .and_then(|hit| hit.knockback.as_ref())
            .map(|_| crate::combat::DirectHitVolley::new(projectile.shot));
        let mut directions = projectile.pellets;
        let Some(last_direction) = directions.pop() else {
            return;
        };
        let last_index = directions.len() as u8;
        let first = self.flights.len();
        self.flights.reserve(directions.len() + 1);
        let origin = projectile.origin;
        let shot = projectile.shot;
        let lift = projectile.lift;
        let leased = projectile.leased;
        let expiry = projectile.expiry_volley;
        // Every physical projectile leaves its own entity where it lands;
        // the Biotic Field keeps its own path (`projectiles::FieldCopies`).
        let impact_spawn = projectile
            .spawn
            .filter(|_| !projectile.field)
            .map(|recipe| ProjectileImpactCreation {
                recipe,
                hero: self.projectile_birth.hero,
                team: self.projectile_birth.team,
                owner: self.projectile_birth.owner,
            });
        let mut launch = |index, direction, ballistics, expiry| {
            let Some(mut flight) = ProjectileFlight::new(
                ballistics,
                origin,
                crate::weapon_spread::lifted(direction, lift),
                None,
            ) else {
                return;
            };
            flight.set_source(shot);
            flight.set_owner_frame(shot.frame);
            if let Some(volley) = &direct_volley {
                flight.set_direct_volley(Arc::clone(volley));
            }
            let entity = if leased {
                token.and_then(|(token, _)| {
                    self.projectiles
                        .as_ref()
                        .and_then(|owner| owner.canonical_entity(token, index))
                })
            } else {
                None
            };
            if let Some((captured_entity, volley)) = expiry {
                flight.set_expiry_volley(volley, entity.unwrap_or(captured_entity), shot.frame);
            }
            if let Some(impact) = &impact_spawn {
                flight.set_impact_spawn(impact.clone());
            }
            self.flights.push(PhysicalProjectile {
                token: token.map(|(token, _)| token),
                shot,
                index,
                entity,
                flight,
            });
        };
        for (index, direction) in directions.into_iter().enumerate() {
            launch(
                index as u8,
                direction,
                projectile.ballistics.clone(),
                expiry.clone(),
            );
        }
        launch(last_index, last_direction, projectile.ballistics, expiry);
        if self.flights.len() == first {
            return;
        }
        // The actor's native output is written on this command's frame, so
        // the drain waits for the room to admit and publish it.
        if token.is_some() && self.runtime.projectile_output_due(&shot) {
            self.output_birth = true;
        }
        if let Some((token, definition)) = token.filter(|_| !projectile.field) {
            let entities = if leased {
                (0..projectile.projectiles)
                    .map(|index| {
                        self.projectiles
                            .as_ref()
                            .and_then(|owner| owner.canonical_entity(token, index))
                            .expect("an admitted volley reserves every physical lease id")
                    })
                    .collect()
            } else {
                Vec::new()
            };
            self.fired.push(FiredProjectile {
                body: self.id,
                token,
                shot,
                definition,
                volleys: u16::from(projectile.volleys),
                origin,
                direction: projectile.direction,
                bound,
                projectiles: projectile.projectiles,
                entities,
            });
        }
    }

    /// The next owner frame. While the body is dead, `kill_feed` says whether
    /// its kill feed pulse may go now (match.py `_body_frames`:
    /// `kill_feed_snapshot`).
    fn next_record(
        &mut self,
        created: bool,
        kill_feed: Option<bool>,
    ) -> io::Result<Option<(Record, Option<u32>)>> {
        if !created {
            return Ok(None);
        }
        let encoder = self.runtime.encoder();
        let snapshot = self
            .runtime
            .snapshot()
            .ok_or_else(|| invalid("body VM is unavailable"))?;
        let (chunk, kind) = if self.stream.latest_data() == 0 {
            let snapshot = encoder.project(snapshot, View::Owner).map_err(invalid)?;
            (
                encoder
                    .queue_full(&mut self.stream, &snapshot)
                    .map_err(invalid)?,
                None,
            )
        } else {
            let replace_initial =
                matches!(self.unsent_delta, Some((_, DeltaKind::InitialOwner(_))));
            let Some(kind) = self
                .stream
                .owner_kind(self.frame, false, replace_initial)
                .map_err(invalid)?
            else {
                return Ok(None);
            };
            let (base_last, base) = self
                .stream
                .base()
                .expect("owner delta requires the baseline");
            tracing::debug!(target: "lucy::owner", base = base_last, "owner delta base");
            let projected = encoder
                .project_cached(snapshot, View::Owner, Some(base), &mut self.projection)
                .map_err(invalid)?;
            let gated;
            let snapshot = match kill_feed {
                Some(allowed) => {
                    gated =
                        projected
                            .clone()
                            .gate_kill_feed(encoder.graphs(), &self.stream, allowed);
                    &gated
                }
                None => projected,
            };
            // A correction goes only when something changed
            // (`SnapshotEncoder::queue_delta`).
            let Some(chunk) = encoder
                .queue_delta(&mut self.stream, snapshot, kind, self.runtime.frame_ms())
                .map_err(invalid)?
            else {
                return Ok(None);
            };
            (chunk, Some(kind))
        };
        let last = chunk.last;
        let replaced = kind.and_then(|kind| {
            self.unsent_delta.replace((last, kind)).map(|(last, _)| {
                self.stream.discard_unsent(last);
                last
            })
        });
        tracing::debug!(
            target: "lucy::owner",
            body = format_args!("{:08X}", self.id.entity),
            chunk = last,
            kind = ?kind,
            processed = self.frame,
            bytes = chunk.update.chunk.as_ref().map_or(0, |chunk| chunk.as_bytes().len()),
            replaced = ?replaced,
            volleys = %self.volleys(),
            keys = ?self.stream.pending().find(|&(number, ..)| number == last).map(|(.., keys)| keys),
            "owner frame queued"
        );
        let record = Record::new(
            chunk.update,
            Delivery::BodyScript {
                id: self.id,
                last,
                delta: kind.is_some(),
            },
        );
        Ok(Some((record, replaced)))
    }

    /// The body's weapon volleys for the `lucy::owner` trace: each active
    /// one as `instance/state #activation start=ms ammo0 var=value`.
    fn volleys(&self) -> String {
        use std::fmt::Write;

        let mut out = String::new();
        let Some(snapshot) = self.runtime.snapshot() else {
            return out;
        };
        for (id, instance) in &snapshot.instances {
            for (raw, state) in &instance.states {
                let lucy_script::vm::StateKind::WeaponVolley {
                    ammo0, ammo_var, ..
                } = state.kind
                else {
                    continue;
                };
                let value = ammo_var.and_then(|var| instance.variables.get(&var.id));
                let _ = write!(
                    out,
                    "{id}/{raw}{} #{} start={} ammo0={ammo0} var={value:?}; ",
                    if state.active { "" } else { "(ended)" },
                    state.activation,
                    state.start_ms,
                );
            }
        }
        out
    }

    fn sent(&mut self, last: u32) {
        if let Some((report, projectiles)) = self.stream.sent(last).zip(self.projectiles.as_mut()) {
            projectiles.owner_sent(
                last,
                report.command_frame,
                |instance, raw| {
                    report
                        .changes
                        .contains(&ChangeKey::State(instance, raw))
                        .then(|| report.snapshot.volley_identity(instance, raw))
                        .flatten()
                },
                |instance, raw| {
                    report
                        .changes
                        .contains(&ChangeKey::VolleyIntroduction(instance, raw))
                },
            );
        }
        if self.unsent_delta.is_some_and(|(queued, _)| queued == last) {
            self.unsent_delta = None;
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lifetime {
    Live,
    Retiring,
    ReusableAt(Duration),
}

/// Whose graphs made an entity ([`WorldDelivery::update_made`]).
#[derive(Clone, Copy)]
enum MadeBy {
    Mode,
    Placeables,
    Spawned,
}

#[derive(Clone, Copy)]
enum Delivery {
    Baseline,
    BotCreate,
    Health {
        revision: u64,
    },
    /// The body's target tags (component 76); a newer one supersedes it.
    Tags {
        revision: u64,
    },
    /// The player's Tab board numbers (match.py `_send_board`); a newer one
    /// supersedes it.
    Board {
        revision: u64,
    },
    CreateBody(BodyId),
    Possession(BodyId),
    DestroyBody(BodyId),
    BodyScript {
        id: BodyId,
        last: u32,
        delta: bool,
    },
    ProjectileConfirm {
        id: BodyId,
        token: ProjectileToken,
    },
    ProjectileDestroy {
        id: BodyId,
        token: ProjectileToken,
    },
    ProjectileFrame {
        id: BodyId,
        token: ProjectileToken,
        last: u32,
        serial: u64,
    },
    Script {
        last: u32,
        close: bool,
    },
    /// A chunk of the game mode entity's frames (`mode_view.rs`).
    Mode {
        last: u32,
    },
    /// Another player's entity, body or statescript (others.rs).
    Other(OtherDelivery),
    /// A Biotic Field entity: its create, frames and destroy
    /// (projectiles.py `_deliver_field`, `FieldArrived`, `_end`).
    Field(FieldDelivery),
    /// A training bot's statescript chunk (bot_script.rs).
    BotFrames {
        last: u32,
    },
    /// A firing bot's rocket on this client (bot_script.rs `SeenDelivery`).
    BotSeen(SeenDelivery),
    /// The player's own copy of his server projectile (projectiles.rs
    /// `ServerCopies`).
    ServerSeen(SeenDelivery),
    /// A server placeable's full frame (placed_script.rs); a newer one
    /// supersedes it.
    Placed {
        last: u32,
    },
    /// The create (false) or destroy (true) of an entity the mode entity's
    /// graphs made ([`WorldDelivery::update_mode_entities`]), whose frames
    /// go as a placeable's ([`Self::Placed`]); or the destroy of a server
    /// placeable that went ([`WorldDelivery::update_placed`]).
    ModeEntity {
        destroy: bool,
    },
    /// The player's spawn room flag (component 74 field 6, `scene.rs`
    /// `spawn_room_flag`); a newer one supersedes it.
    SpawnFlag {
        revision: u64,
    },
    /// The current body's filter word with or without [`crate::scene::SHIELDED`]
    /// (`WorldDelivery::shield_step`); a newer one supersedes it.
    Filter {
        revision: u64,
    },
}

/// How far a bot got on this client's screen (`WorldDelivery::bot_shown`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BotSight {
    /// Its first movement record went out in this datagram.
    Sent(u32),
    /// That datagram arrived; the commands of the datagram that said so
    /// were made before the client could draw it.
    Arrived,
    /// Drawn for commands after this frame (none: all of them).
    Shown(Option<u32>),
}

pub struct Record {
    update: EntityUpdate,
    delivery: Delivery,
    /// The record's part, when its chunk goes in parts (`parts.rs`).
    part: Option<Part>,
}

impl Record {
    fn new(update: EntityUpdate, delivery: Delivery) -> Self {
        Self {
            update,
            delivery,
            part: None,
        }
    }

    pub(crate) fn baseline(update: EntityUpdate) -> Self {
        Self::new(update, Delivery::Baseline)
    }

    fn script(chunk: ScriptChunk, close: bool) -> Self {
        Self::new(
            chunk.update,
            Delivery::Script {
                last: chunk.last,
                close,
            },
        )
    }
}

pub(crate) struct Ready<'a> {
    index: usize,
    record: &'a Arc<Record>,
}

impl Ready<'_> {
    pub(crate) fn tracked(&self) -> Arc<Record> {
        Arc::clone(self.record)
    }
}

impl Borrow<EntityUpdate> for Ready<'_> {
    fn borrow(&self) -> &EntityUpdate {
        &self.record.update
    }
}

enum InputWork {
    Message {
        message: Message,
        tick: u32,
        received: Duration,
    },
    Skin {
        hero: u64,
        tick: u32,
        received: Duration,
    },
    Command {
        command: Command,
        pending: Option<PendingCommand>,
        /// The server made the frame's input up: a dry tick's repeat or
        /// neutral frame ([`InputQueue::repeat`]), not his client's command.
        guessed: bool,
    },
    Leave,
}

/// The frames of the body's script before a command that its mover can't
/// pose: the first missing frame and the one before the command run the
/// body's last input held ([`repeated`]), the frames between only its
/// timers. A held button stays held across the gap: a neutral frame there
/// released and pressed it again, which the client never did (HitPredict,
/// item 1: a second shot, the ammo counter going up and down).
#[derive(Default)]
struct ScriptGap {
    first: Option<u32>,
    tail: Range<u32>,
}

impl ScriptGap {
    fn before(script_frame: u32, first_pose: u32) -> Self {
        let first_missing = script_frame.saturating_add(1);
        if first_missing >= first_pose {
            return Self::default();
        }
        let last_missing = first_pose - 1;
        Self {
            first: Some(first_missing),
            tail: (first_missing + 1).max(last_missing.saturating_sub(MAX_SCRIPT_TAIL))..first_pose,
        }
    }
}

impl Iterator for ScriptGap {
    type Item = (u32, BodyStep);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(frame) = self.first.take() {
            return Some((frame, BodyStep::UnposedBoundary));
        }
        let frame = self.tail.next()?;
        let step = if self.tail.is_empty() {
            BodyStep::UnposedBoundary
        } else {
            BodyStep::UnposedTimer
        };
        Some((frame, step))
    }
}

struct PendingCommand {
    poses: Poses,
    gap: ScriptGap,
}

impl PendingCommand {
    fn new(poses: Poses, script: Option<&BodyScript>) -> Self {
        let gap = script
            .zip(poses.next_frame())
            .map_or_else(ScriptGap::default, |(script, first_pose)| {
                ScriptGap::before(script.frame, first_pose)
            });
        Self { poses, gap }
    }
}

/// What a late command showed that the commands run in its place lacked
/// ([`InputQueue::reconcile`]); the next command run takes it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct LateInput {
    /// Buttons pressed in the late commands.
    pressed: u32,
    /// Buttons released in the late commands.
    released: u32,
    /// The sub-frame click of the last late press.
    click: Option<lucy_wire::commands::Click>,
    /// The last one-shot action of the late commands.
    action: u8,
}

/// A player's input, in command-frame order (GDC 2017, Ford 30:50; Reed
/// s.42). Commands wait in `buffer` until a tick runs them
/// ([`InputQueue::release`]): one a tick, the next of the client's frames.
/// Frames already run or admitted are dropped (the client's redundant
/// window resends them); later ones wait. A tick that finds no command
/// first waits for it, up to [`MAX_WAIT`] ticks in a row: the frame then
/// runs with its own input when it comes, as the client predicted it. A
/// longer silence runs the client's last input again for the next frame
/// each tick (retail duplicates the last input), so his body goes on for
/// the others, for at most [`MAX_REPEATS`] frames since his last datagram;
/// then each dry tick runs a neutral frame, his aim with nothing held, so a
/// silent body falls and its timers run but it neither walks nor fires.
/// When the real command of a frame run so comes, the presses it had and
/// the frame lacked go with the next command run, so no press is lost,
/// though it runs a few frames after the client's (a misprediction the
/// client's rollback shows as a volley begun twice,
/// refs/reports/OwnerPrediction.md "DayLatePress"). A game message keeps
/// its place among the commands: it runs at the boundary before the first
/// command released after it, the frame the next owner frame names.
#[derive(Default)]
struct InputQueue {
    work: VecDeque<InputWork>,
    /// Commands and messages not yet released, in arrival order.
    buffer: VecDeque<InputWork>,
    /// Input that runs as it comes, with no buffer: an AI player's, made on
    /// the server a tick at a time.
    immediate: bool,
    first_admitted: Option<u32>,
    /// The newest frame admitted: a client's command, a repeat or a
    /// neutral frame.
    admitted: Option<u32>,
    processed: Option<u32>,
    /// The client's newest command (late ones included): a dry tick past
    /// the wait repeats it.
    last: Option<Command>,
    /// The buttons of the last command released.
    ran: u32,
    /// Ticks in a row that found no command while the client sends for a
    /// live body: the waits, then the repeats and neutral frames.
    dry: u32,
    /// Frames repeated since the client's last datagram with commands, up
    /// to [`MAX_REPEATS`].
    repeats: u32,
    /// Ticks in a row with more than [`BUFFER_TARGET`] commands left waiting.
    surplus: u32,
    /// A command of the client came since the last tick.
    arrived: bool,
    late: LateInput,
    /// The client's lead: how early the command frames that came for the
    /// first time since the last release arrived, the latest of them (its
    /// frame less the server's last tick when it came), until a release
    /// takes it ([`clock_flags`]).
    arrival_lead: Option<i32>,
    /// The lead the clock flags follow: the last release's `arrival_lead`,
    /// kept while no new frame comes.
    lead: i32,
    /// The ch3 clock flags of the frames sent after the last release.
    clock: u8,
    closing: bool,
}

impl InputQueue {
    fn pending(&self) -> usize {
        self.work.len() + self.buffer.len()
    }

    /// The commands in hand for the coming ticks.
    fn depth(&self) -> usize {
        self.buffer
            .iter()
            .filter(|work| matches!(work, InputWork::Command { .. }))
            .count()
    }

    fn push(&mut self, work: InputWork) -> bool {
        if self.closing {
            return false;
        }
        if self.pending() == MAX_PENDING_INPUT {
            self.close_after_prefix();
            return false;
        }
        if self.immediate {
            // Runs as it comes: its buttons are the ones run
            // ([`Self::take_late`], which the Workshop's Is Button Held reads).
            let work = match work {
                InputWork::Command {
                    command,
                    pending,
                    guessed,
                } => InputWork::Command {
                    command: self.take_late(command),
                    pending,
                    guessed,
                },
                work => work,
            };
            self.work.push_back(work);
        } else {
            self.buffer.push_back(work);
        }
        true
    }

    fn commands(&mut self, tick: u32, commands: &[Command]) {
        if self.closing || commands.is_empty() {
            return;
        }
        // Late (newest at or before `admitted`) or with frames the client
        // skipped (fewer commands than frames) after a stall.
        tracing::debug!(
            target: "lucy::input",
            tick,
            oldest = commands[0].frame,
            newest = commands[commands.len() - 1].frame,
            count = commands.len(),
            admitted = ?self.admitted,
            "commands arrived"
        );
        // How early each command frame arrives, the first time it does
        // (the redundant window resends older ones): the oldest new frame
        // came the latest ([`clock_flags`]). A datagram that waited, or a
        // burst after a stall, shows a small lead or none.
        let seen = self.last.map(|command| command.frame);
        if let Some(first) = commands.iter().find(|command| {
            seen.is_none_or(|seen| (1..FRAME_HALF).contains(&frame_distance(command.frame, seen)))
        }) {
            let lead = first.frame.wrapping_sub(tick) as i32;
            self.arrival_lead = Some(self.arrival_lead.map_or(lead, |earlier| earlier.min(lead)));
        }
        // The client sends: a dry tick may repeat his newest input again,
        // late ones included (he is behind the frames run, not silent).
        self.repeats = 0;
        self.reconcile(commands);
        let (fresh, boundary) = command_prefix(self.admitted, tick, commands);
        for command in fresh {
            if !self.push(InputWork::Command {
                command,
                pending: None,
                guessed: false,
            }) {
                return;
            }
            self.first_admitted.get_or_insert(command.frame);
            self.admitted = Some(command.frame);
            self.last = Some(command);
            self.arrived = true;
        }
        if boundary.is_some() {
            self.close_after_prefix();
        }
    }

    /// The client's commands of frames a dry tick ran with its last input
    /// repeated. Each press and release they had (a button down that was
    /// up in the command before, or the reverse) is kept for the next
    /// command run; the newest becomes the input a dry tick repeats.
    fn reconcile(&mut self, commands: &[Command]) {
        let (Some(mut last), Some(admitted)) = (self.last, self.admitted) else {
            return;
        };
        for &late in commands {
            // Only frames past the client's newest command and up to the
            // newest admitted, the repeats: older ones ran or are duplicates.
            let after = frame_distance(late.frame, last.frame);
            if after == 0
                || after >= FRAME_HALF
                || frame_distance(admitted, late.frame) >= FRAME_HALF
            {
                continue;
            }
            let pressed = late.buttons & !last.buttons & !SUBFRAME;
            self.late.pressed |= pressed;
            self.late.released |= last.buttons & !late.buttons & !SUBFRAME;
            if pressed != 0 && late.click.is_some() {
                self.late.click = late.click;
            }
            if late.action != 0 {
                self.late.action = late.action;
            }
            tracing::debug!(
                target: "lucy::input",
                frame = late.frame,
                buttons = format_args!("{:#x}", late.buttons),
                pressed = format_args!("{pressed:#x}"),
                "late command of a repeated frame"
            );
            last = late;
        }
        self.last = Some(last);
    }

    /// The input of `ticks` server ticks (one, more after ticks the clock
    /// skipped): the next command in frame order each, with the messages
    /// before it. More when more than [`MAX_BUFFERED`] would wait, or when
    /// more than [`BUFFER_TARGET`] waited for [`DRAIN_TICKS`] ticks. None
    /// when no more than the target is in hand while the client sends (the
    /// buffer grows by one). With no command in hand, the messages, and
    /// while the client sends for a live body (`body`) the dry tick waits
    /// for his next frame, up to [`MAX_WAIT`] in a row; each later one
    /// runs the next frame: his last input again, past [`MAX_REPEATS`]
    /// such frames since his last datagram a neutral one ([`neutral`]).
    /// Sets the clock flags the client's next frames get from his lead
    /// ([`clock_flags`]).
    fn release(&mut self, ticks: u32, body: bool) {
        self.clock = 0;
        if self.immediate || self.closing {
            return;
        }
        let arrived = std::mem::take(&mut self.arrived);
        let depth = self.depth();
        let sending = body && self.last.is_some();
        if let Some(lead) = self.arrival_lead.take() {
            self.lead = lead;
        }
        if sending {
            self.clock = clock_flags(self.lead);
        }
        if depth == 0 {
            self.surplus = 0;
            self.work.append(&mut self.buffer);
            if sending {
                if self.dry == 0 {
                    tracing::debug!(
                        target: "lucy::input",
                        frame = ?self.admitted.map(|frame| frame.wrapping_add(1)),
                        "input buffer dry: the body waits for the client's next command"
                    );
                }
                let waited = self.dry.max(MAX_WAIT);
                self.dry = self.dry.saturating_add(ticks);
                self.repeat(self.dry.saturating_sub(waited));
            }
            return;
        }
        if self.dry != 0 {
            tracing::debug!(
                target: "lucy::input",
                ticks = self.dry,
                depth,
                "input buffer refilled after dry ticks"
            );
            self.dry = 0;
        }
        if depth <= BUFFER_TARGET && arrived && ticks == 1 {
            tracing::debug!(
                target: "lucy::input",
                depth,
                "input buffer grows: the command waits a tick"
            );
            return;
        }
        let mut count = (ticks as usize).max(depth.saturating_sub(MAX_BUFFERED));
        self.surplus = if depth.saturating_sub(count) > BUFFER_TARGET {
            self.surplus + 1
        } else {
            0
        };
        if self.surplus >= DRAIN_TICKS {
            self.surplus = 0;
            count += 1;
        }
        let count = count.min(depth);
        if count > 1 {
            tracing::debug!(
                target: "lucy::input",
                depth,
                count,
                "input buffer catches up"
            );
        }
        let mut released = 0;
        while released < count {
            let work = match self.buffer.pop_front().expect("buffered command") {
                InputWork::Command {
                    command,
                    pending,
                    guessed,
                } => {
                    released += 1;
                    InputWork::Command {
                        command: self.take_late(command),
                        pending,
                        guessed,
                    }
                }
                work => work,
            };
            self.work.push_back(work);
        }
    }

    /// A dry buffer past the wait: the next `count` frames, each the
    /// client's newest input held ([`held`], however many frames behind it
    /// is: a client behind the frames run still sends), or past
    /// [`MAX_REPEATS`] since his last datagram a neutral frame.
    fn repeat(&mut self, count: u32) {
        let Some(last) = self.last else {
            return;
        };
        for _ in 0..count {
            let Some(frame) = self
                .admitted
                .map(|frame| frame.wrapping_add(1))
                .filter(|&frame| frame <= MAX_LEASE_FRAME)
            else {
                return;
            };
            let command = if self.repeats < MAX_REPEATS {
                self.repeats += 1;
                let command = self.take_late(held(last, frame));
                tracing::debug!(
                    target: "lucy::input",
                    frame,
                    buttons = format_args!("{:#x}", command.buttons),
                    "input buffer dry: the last input repeated"
                );
                command
            } else {
                tracing::debug!(
                    target: "lucy::input",
                    frame,
                    "input buffer dry: a neutral frame"
                );
                self.take_late(neutral(last, frame))
            };
            self.admitted = Some(frame);
            self.work.push_back(InputWork::Command {
                command,
                pending: None,
                guessed: true,
            });
        }
    }

    /// `command` with the late presses and releases
    /// ([`InputQueue::reconcile`]): a button the repeats held through a
    /// late release is up for this frame if this command holds it (the
    /// next presses it again); one they never pressed is down for this
    /// frame if this command doesn't hold it. The click and the action go
    /// with it. A press or release can come a few frames late, never twice
    /// or not at all.
    fn take_late(&mut self, mut command: Command) -> Command {
        let late = std::mem::take(&mut self.late);
        let release = late.released & self.ran & command.buttons;
        let press = late.pressed & !self.ran & !command.buttons;
        command.buttons = (command.buttons & !release) | press;
        if press != 0 && command.click.is_none() {
            if let Some(click) = late.click {
                command.click = Some(click);
                command.buttons |= SUBFRAME;
            }
        }
        if command.action == 0 {
            command.action = late.action;
        }
        self.ran = command.buttons;
        command
    }

    /// The client's newest command frame.
    fn newest_real(&self) -> Option<u32> {
        self.last.map(|last| last.frame)
    }

    fn close_after_prefix(&mut self) {
        while let Some(work) = self.buffer.pop_front() {
            let work = match work {
                InputWork::Command {
                    command,
                    pending,
                    guessed,
                } => InputWork::Command {
                    command: self.take_late(command),
                    pending,
                    guessed,
                },
                work => work,
            };
            self.work.push_back(work);
        }
        self.work.push_back(InputWork::Leave);
        self.closing = true;
    }

    fn clear(&mut self) {
        self.work.clear();
        self.buffer.clear();
        self.admitted = self.processed;
        self.last = None;
        self.ran = 0;
        self.dry = 0;
        self.surplus = 0;
        self.arrived = false;
        self.late = LateInput::default();
        self.clock = 0;
        self.closing = false;
    }
}

/// Hero switches waiting for their controller frame (notices.py `Notices`).
#[derive(Default)]
struct SwitchNotices {
    waiting: VecDeque<Switch>,
    /// The controller chunk of the last notice frame.
    chunk: Option<u32>,
    sent_at: Option<Duration>,
}

/// One player of a room for [`show_players`]: his place in the match and
/// his peer's world, if his game is connected.
pub struct RoomPlayer<'a, 'w> {
    pub appearance: PlayerAppearance<'a>,
    pub world: Option<&'w mut WorldDelivery>,
    /// A dummy bot (`STU_FC3921B1`, the Practice Range's Training Partner):
    /// the clients get his card without a "joined" or "left" line.
    pub dummy: bool,
}

/// Bring every client of a room up to date on the other players
/// (match.py `update`: `_show_players`, `ensure_remote_body`,
/// `Observers.update`, `Notices.update`). Each player's view is built once
/// from his peer; each client's bookkeeping then follows the views. Returns
/// each player's 20308 messages for the reliable channel, by slot.
pub fn show_players(
    scene: &PreparedScene,
    players: &mut [RoomPlayer<'_, '_>],
    tick: u32,
    now: Duration,
) -> Vec<Vec<Message>> {
    let controller = scene.controller();
    let entry = move |hero| controller.team_entry_frame(hero);
    let context = ShowContext {
        map: scene.map(),
        pools: scene.pools(),
        entry: &entry,
        tick,
        switch_notices: scene.switch_notices(),
    };
    let mut taken: Vec<_> = players
        .iter_mut()
        .map(|player| {
            player
                .world
                .as_deref_mut()
                .filter(|world| world.world_started() && !world.headless)
                .map(|world| world.others.take())
        })
        .collect();
    let outputs: Vec<_> = {
        // A body is projected for observers only when another client of
        // the room takes its frames.
        let observed = |slot: usize, body: BodyId| {
            taken.iter().enumerate().any(|(viewer, others)| {
                viewer != slot && others.as_ref().is_some_and(|others| others.observes(body))
            })
        };
        let views: Vec<_> = players
            .iter()
            .enumerate()
            .map(|(slot, player)| PlayerView {
                dummy: player.dummy,
                ..match player.world.as_deref() {
                    Some(world) => {
                        world.player_view(&player.appearance, scene, |body| observed(slot, body))
                    }
                    None => PlayerView::absent(&player.appearance),
                }
            })
            .collect();
        // What each client can name in a kill feed line besides the other
        // players' bodies (combat.py `kill_feed_allowed`).
        let readiness: Vec<_> = players
            .iter()
            .map(|player| {
                player
                    .world
                    .as_deref()
                    .map_or_else(ViewerReadiness::default, WorldDelivery::readiness)
            })
            .collect();
        taken
            .iter_mut()
            .enumerate()
            .map(|(slot, others)| {
                Some(
                    others
                        .as_mut()?
                        .show(&context, &views, slot, &readiness[slot]),
                )
            })
            .collect()
    };
    players
        .iter_mut()
        .zip(taken)
        .zip(outputs)
        .map(|((player, others), output)| {
            let (Some(world), Some(others)) = (player.world.as_deref_mut(), others) else {
                return Vec::new();
            };
            world.others = others;
            let cards = match output {
                Some(Ok(output)) => world.apply_shown(output),
                _ => Vec::new(),
            };
            if let Err(error) = world.send_notices(scene, tick, now) {
                eprintln!(
                    "hero switch notice for {:08X} failed ({error})",
                    world.owner
                );
            }
            if let Err(error) = world.send_multikills(scene, tick) {
                eprintln!("multikill pulse for {:08X} failed ({error})", world.owner);
            }
            if let Err(error) = world.send_hero_select(scene, tick) {
                eprintln!("hero select frame for {:08X} failed ({error})", world.owner);
            }
            world.send_controller_ack(tick, now);
            cards
        })
        .collect()
}

/// What a controller frame shows of hero select: open, the pick, the skin
/// selector and the hero he plays ([`WorldDelivery::send_hero_select`]).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SelectShown {
    open: bool,
    pick: Option<u64>,
    skins: bool,
    hero: Option<u64>,
}

pub struct WorldDelivery {
    owner: u32,
    queued: Vec<Arc<Record>>,
    /// The queued records in parts (`parts.rs`).
    parts: Parts,
    created: HashSet<u32>,
    bots: HashSet<u32>,
    /// Each bot's way onto this client's screen (`bot_shown`).
    bot_sights: HashMap<u32, BotSight>,
    health_updates: HashMap<u32, u64>,
    health_revision: u64,
    /// The target tag updates of the current body and the bots this client
    /// doesn't have yet, by entity: the revision of the newest.
    tag_updates: HashMap<u32, u64>,
    /// The revision of each bot's target tags this client was given,
    /// in its create or an update ([`crate::bot_script::BotScripts::tags`]).
    bot_tags: HashMap<u32, u64>,
    started: Option<u32>,
    pub presentation_due: bool,
    controller: BodyStream<ProjectedSnapshot>,
    mode: ModeView,
    /// What the last controller frame showed of hero select; a change sends
    /// the next ([`Self::send_hero_select`]).
    select_shown: Option<SelectShown>,
    /// What the last controller frame carried, without a hero switch
    /// notice; a change of the script's projection sends the next
    /// ([`Self::controller_changed`]).
    controller_sent: Option<ProjectedSnapshot>,
    /// The controller snapshot's revision [`Self::controller_changed`] last
    /// projected.
    controller_seen: Option<Revision>,
    /// The controller script's last projection
    /// ([`crate::controller::Controller::controller_projection`]).
    controller_kept: Option<ProjectionCache>,
    /// Hero select stays shown open after a pick while the heroes assemble
    /// (match.py `game_message`), though `288B` closes it (module notes of
    /// `crate::controller`): until the client closes it or the countdown
    /// ends.
    keep_open: bool,
    /// The messages the mode graph holds to every entity now
    /// ([`Self::set_mode_held`]): where it holds `06FD` a new body takes
    /// the respawn seconds from it.
    mode_held: Vec<u64>,
    body: Option<Body>,
    retained: BTreeMap<u32, StoredBody>,
    possessions: Possessions,
    in_body_context: bool,
    stale_after_context: bool,
    bound: Option<BodyId>,
    generation: u64,
    bodies: HashMap<u32, (u64, Lifetime)>,
    input: InputQueue,
    mover: Option<Mover>,
    /// The other bodies that block the moves of this player's body
    /// ([`WorldDelivery::set_blockers`]), and the frame after which each
    /// blocks his commands (none: all of them), in that order.
    blockers: Vec<CapsulePose>,
    blockers_from: Vec<Option<u32>>,
    body_script: Option<BodyScript>,
    /// The body's script stopped on a fault: a pick of the same hero gets a
    /// new body with a new script (match.py `body_script_failed`).
    script_failed: bool,
    projectile_destroys: HashMap<u32, (BodyId, ProjectileToken)>,
    /// What the player's projectiles ask of the room since the match last
    /// took it (projectiles.py `_end`, `_field`).
    projectile_events: Vec<(BodyId, ProjectileEvent)>,
    /// The Biotic Field entities this client has (projectiles.py
    /// `Shot.field_ids`).
    fields: FieldCopies,
    /// The player's own copies of his server projectiles (Biotic Grenade).
    server_copies: ServerCopies,
    /// The hits and melees of the processed input, for the match.
    shots: Vec<PosedShot>,
    others: Others,
    /// The player's last hero switch, for the chat lines.
    switch: Option<Switch>,
    switches: u64,
    /// The heroes he changed from since the match last took them
    /// ([`Self::take_heroes_left`]).
    heroes_left: Vec<u64>,
    notices: SwitchNotices,
    /// Bodies of this player's ring that other clients still reference.
    retained_elsewhere: HashSet<u32>,
    /// The training bots' statescript on this client.
    bot_views: BotViews,
    /// The server placeables' statescript on this client.
    placed_views: PlacedViews,
    /// The server placeables a mode graph removed
    /// ([`PreparedScene::remove_placeables`]): their creates not sent yet
    /// go no more.
    removed_placed: HashSet<u32>,
    /// The entities the mode entity's graphs made that this client is
    /// given (their create queued), and those whose destroy hasn't arrived.
    mode_entities: HashSet<u32>,
    mode_entity_destroys: HashSet<u32>,
    /// The entities the placeables' graphs made that this client is given
    /// (a health pack's visual), as [`Self::mode_entities`].
    placed_made: HashSet<u32>,
    spawned_entities: HashSet<u32>,
    /// Latest live actor poses, replaced each simulation update and sent
    /// transiently only after that client's create ACK.
    spawned_movement: Vec<(u32, Movement)>,
    /// The bodies the target searches can find, as the match last placed
    /// them; a new body starts with them.
    target_candidates: Vec<TargetCandidate>,
    /// The pickups the placeables held as the match last looked; a new
    /// body starts with them.
    pickups: Vec<Pickup>,
    /// The map placeables' entity variables now ([`Self::set_map_variables`]).
    map_variables: Arc<[(u32, Variables)]>,
    /// The entities the match's Invincible states hold now
    /// ([`Self::set_invincible`]).
    invincible: Arc<[u32]>,
    /// The current body's death and respawn (combat.py `Vitals.died_at`).
    death: Option<BodyDeath>,
    /// Who last hurt which of the player's bodies, and when: the player
    /// sources of damage, for the eliminations a death credits
    /// ([`Self::recent_attackers`]).
    attackers: Vec<Attack>,
    /// The last knock of the player's body, for the environment kill it
    /// credits ([`Self::knocked_by`]).
    knocks: KnockCredit,
    /// The pools of a body that runs no script (combat.py `Vitals` from
    /// `pools.body_pools`).
    plain_vitals: Option<Vitals>,
    /// Changes of the current body's pools, for the other clients.
    body_health: u64,
    /// The current body's target tags (component 76) with their revision,
    /// once its states changed them: its own client and the others get
    /// them (`ALLIED HEALTH BARS`: `0D24` reads the viewer's tags).
    body_tags: Option<(BodyId, u64, WorldComponent)>,
    tag_revision: u64,
    board: BoardDelivery,
    /// The PvP "assemble your team" countdown runs (match.py `assembling`):
    /// a pick keeps hero select open, which shows the skin selector.
    assembling: bool,
    /// The mode's own graph drives the match (`MatchFlow::follows_graph`):
    /// hero select and its skin selector are the graphs' own.
    mode_graph: bool,
    /// An AI player's world (`crate::ai`): no client receives it, so it
    /// views nobody, and its records arrive as soon as they are ready
    /// ([`Self::deliver_locally`]).
    headless: bool,
    /// An AI player's AI entity and the difficulty identifier it plays at
    /// (`lucy_script::ai_definitions`); none for a human's world. Each
    /// body he plays is possessed by the AI entity, made from that body's
    /// AI definition.
    ai: Option<(u32, u64)>,
    /// Whether the match is in overtime (game-rules.md 11): every body's
    /// mode script reads it as the mode entity's #3392e, and `0C8E` adds
    /// 3 s to a respawn for it.
    overtime: bool,
    /// The hero settings the player's client last sent (21604); every body
    /// he plays takes them. They are the client's, so a new world keeps them.
    hero_settings: HeroSettings,
    /// Whether the living body stood in one of its team's spawn rooms when
    /// last measured ([`Self::area_step`]); `None` when it is dead or gone,
    /// or its team has no room on the map.
    spawn_room: Option<bool>,
    /// The spawn room flag (component 74 field 6) as last queued, and its
    /// revision; the player's create sends it set.
    spawn_flag: (bool, u64),
    /// Whether the current body's filter word (component 26) as last
    /// queued carries [`crate::scene::SHIELDED`], and its revision; a new body's create
    /// sends it without.
    shield: (bool, u64),
    /// A hero picked while the body was dead: the respawn plays it.
    respawn_hero: Option<(u64, SkinTheme)>,
    /// The hero the controller's graph forced on him (the Workshop's Start
    /// Forcing Player To Be Hero, `ControllerScript::forced_hero`), until
    /// [`Self::change_to_forced_hero`] makes its body.
    forced_hero: Option<u64>,
    /// A body placed at a spawn point and its facing (1/65536 turns): the
    /// view turn (25008) waits for its possession to arrive
    /// ([`Self::take_spawn_view`]).
    spawn_view: Option<(BodyId, i32)>,
    /// The hurt notices (25000) of the hits the current body took, for the
    /// match to send ([`Self::take_hurt_notices`]).
    hurt: Vec<CombatNotice>,
    /// The player's controller graph (`0C90`) in the VM, from the world's
    /// start: hero select (`288B`) takes his picks and opens, its snapshot
    /// is his controller frames, and it counts his multikills
    /// (`crate::announcer`). Whether a pulse waits for its controller frame.
    controller_script: Option<ControllerScript>,
    /// The pose the current body's last graph teleport left it in (a
    /// Workshop Teleport, `STU_CFCE55DC` in the controller's scope), when
    /// the body keeps no correction history, until a frame carries it to
    /// the owner as a correction ([`Self::apply_body_moves`]).
    teleported: Option<Movement>,
    /// The scope instances the controller's scope states opened or closed
    /// on entities other than his current body, for the match
    /// ([`Self::take_scope_changes`]).
    controller_scopes: Vec<ScopeChange>,
    multikill_due: bool,
    /// The notices of the changes his body's modifiers made to the hits on
    /// it (`lucy_script::vm::MODIFIED`), and what the sources of his
    /// body's health changes dealt ([`Self::source_dealt`]), to go with its
    /// messages.
    modified: Vec<GameMessage>,
    /// The ends of the persistent sends his bodies' scripts held as they
    /// stopped ([`Self::take_message_ends`]).
    retired_sends: Vec<MessageEnd>,
    /// Where his bodies come into the world instead of a spawn point, and
    /// their facing (1/65536 turns): a dummy bot's ([`Self::make_dummy_bot`]).
    placement: Option<([f64; 3], i32)>,
}

/// The entity variables of a body's hero settings
/// (`lucy_content::hero_settings`): the setting identifier's index holds
/// the client's value, else the default. That covers the every-hero settings
/// the client sends (null at DEFAULT, which it sends as no entry) and the
/// settings the body's graphs read on the server (the data's default when
/// the client sent none, as it sends only settings saved away from their
/// DEFAULT). A value is encoded as the client
/// keeps it (`0x7FF789B7F0F0` compares a saved entry with the default so): a
/// float as the bits of an f64, a bool as 0 or 1, an identifier as its GUID.
/// Values are yielded in entity-map override order, without a temporary map.
pub fn hero_setting_variables(
    settings: &HeroSettings,
    hero: u64,
) -> impl Iterator<Item = (u32, ScriptValue)> + '_ {
    let sent = SENT_SETTINGS
        .iter()
        .map(|&setting| (setting, SettingDefault::Identifier(None)));
    let read = script_settings(hero).map(|setting| (setting.setting, setting.default));
    sent.chain(read).map(move |(setting, default)| {
        let value = match (default, settings.value(hero, setting)) {
            (SettingDefault::Bool(_), Some(value)) => ScriptValue::Bool(value != 0),
            (SettingDefault::Bool(value), None) => ScriptValue::Bool(value),
            (SettingDefault::Float(_), Some(bits)) => ScriptValue::Float(f64::from_bits(bits)),
            (SettingDefault::Float(value), None) => ScriptValue::Float(f64::from(value)),
            (SettingDefault::Identifier(_), Some(0)) | (SettingDefault::Identifier(None), None) => {
                ScriptValue::Null
            }
            (SettingDefault::Identifier(_), Some(value))
            | (SettingDefault::Identifier(Some(value)), None) => ScriptValue::Asset(value),
        };
        (setting as u32, value)
    })
}

/// A body's death (combat.py `Vitals.death_tick`, `killer`) and when it
/// respawns.
///
/// A body whose mode body script counts the respawn (`0C8E`,
/// [`OwnerBodyRuntime::counts_respawn`]) respawns when that script sends
/// [`RESPAWN_READY`] to the mode. Stand-in (loose ends, "Respawn without
/// `0C8E`"): a body without such a script (Deathmatch, Team Deathmatch,
/// Bounty Hunter and the tutorial, whose body scripts send no `0685`, or a
/// body whose script failed) respawns the mode's `06FD` seconds after its
/// death ([`PreparedScene::respawn_time`]).
#[derive(Clone, Copy, Debug)]
struct BodyDeath {
    body: BodyId,
    killer: u32,
    tick: u32,
    died_at: Duration,
    /// When the respawn is due: from the script's `0685` on, or the next
    /// try while every body id is still reserved; none: not yet.
    due: Option<Duration>,
    /// Where a revival brings the player back (his graphs revived the
    /// body: the Workshop's Resurrect); none: the respawn's place.
    revive_at: Option<[f64; 3]>,
}

/// How a hit on the player's body ended (combat.py `_damage`): the damage
/// dealt, whether it killed the body, and the hit's tags as the body's
/// damage modifiers left them, for its messages
/// ([`WorldDelivery::send_hit_messages`]).
#[derive(Clone, Debug, PartialEq)]
pub struct BodyDamage {
    /// The damage the hit brought, after the body's damage-taken
    /// modifiers (its contact message's amount, `00C8.025`).
    pub taken: f64,
    pub dealt: f64,
    pub killed: bool,
    pub tags: DamageTags,
    /// What it took from the body's named pools
    /// (`lucy_script::vitals::Damage::drained`).
    pub drained: Vec<(u64, f64)>,
}

/// A hit that hurt one of the player's bodies ([`WorldDelivery::attackers`]).
#[derive(Clone, Copy, Debug)]
struct Attack {
    body: u32,
    source: u32,
    at: Duration,
}

/// The Tab board the client has (match.py `stats_sent`, `next_stats`).
#[derive(Default)]
struct BoardDelivery {
    sent: Option<WorldComponent>,
    next: Duration,
    revision: u64,
}

/// combat.py `kill_feed_allowed`: a death's pulse goes out first only
/// while it is fresh (`ClientOnlyPulser.FRESH_MS`, 500 ms of world ticks).
const KILL_FEED_FRESH_MS: u64 = 500;

/// match.py `STATS_EVERY`.
pub const STATS_EVERY: Duration = Duration::from_millis(500);

pub(crate) fn kill_feed_fresh(tick: u32, death_tick: u32) -> bool {
    tick >= death_tick
        && u64::from(tick - death_tick) * TICK_PERIOD.as_millis() as u64 <= KILL_FEED_FRESH_MS
}

impl WorldDelivery {
    pub fn new(owner: u32) -> Self {
        Self {
            owner,
            queued: Vec::new(),
            parts: Parts::default(),
            created: HashSet::new(),
            bots: HashSet::new(),
            bot_sights: HashMap::new(),
            health_updates: HashMap::new(),
            health_revision: 0,
            tag_updates: HashMap::new(),
            bot_tags: HashMap::new(),
            started: None,
            presentation_due: false,
            controller: {
                let mut stream = BodyStream::new(owner);
                // Controller queueing already follows the player's create;
                // it does not wait for a separate body create.
                stream.create_arrived();
                stream
            },
            mode: ModeView::new(),
            select_shown: None,
            controller_sent: None,
            controller_seen: None,
            controller_kept: None,
            keep_open: false,
            mode_held: Vec::new(),
            body: None,
            retained: BTreeMap::new(),
            possessions: Possessions::default(),
            in_body_context: false,
            stale_after_context: false,
            bound: None,
            generation: 0,
            bodies: HashMap::new(),
            input: InputQueue::default(),
            mover: None,
            blockers: Vec::new(),
            blockers_from: Vec::new(),
            body_script: None,
            script_failed: false,
            projectile_destroys: HashMap::new(),
            projectile_events: Vec::new(),
            fields: FieldCopies::default(),
            server_copies: ServerCopies::default(),
            shots: Vec::new(),
            others: Others::default(),
            switch: None,
            switches: 0,
            heroes_left: Vec::new(),
            notices: SwitchNotices::default(),
            retained_elsewhere: HashSet::new(),
            bot_views: BotViews::default(),
            placed_views: PlacedViews::default(),
            removed_placed: HashSet::new(),
            mode_entities: HashSet::new(),
            mode_entity_destroys: HashSet::new(),
            placed_made: HashSet::new(),
            spawned_entities: HashSet::new(),
            spawned_movement: Vec::new(),
            target_candidates: Vec::new(),
            pickups: Vec::new(),
            map_variables: Arc::new([]),
            invincible: Arc::new([]),
            death: None,
            attackers: Vec::new(),
            knocks: KnockCredit::default(),
            plain_vitals: None,
            body_health: 0,
            body_tags: None,
            tag_revision: 0,
            board: BoardDelivery::default(),
            assembling: false,
            mode_graph: false,
            headless: false,
            ai: None,
            overtime: false,
            hero_settings: HeroSettings::default(),
            spawn_room: None,
            spawn_flag: (true, 0),
            shield: (false, 0),
            respawn_hero: None,
            forced_hero: None,
            spawn_view: None,
            hurt: Vec::new(),
            controller_script: None,
            teleported: None,
            controller_scopes: Vec::new(),
            multikill_due: false,
            modified: Vec::new(),
            retired_sends: Vec::new(),
            placement: None,
        }
    }

    /// The world of an AI player, whose body the server plays without a
    /// client (`crate::ai`): his AI entity possesses each body he plays at
    /// a difficulty (`possessor`: the entity and a difficulty identifier,
    /// `lucy_script::ai_definitions::EASY` and up), or none, as a dummy
    /// bot's controller possesses his body.
    pub fn headless(owner: u32, possessor: Option<(u32, u64)>) -> Self {
        let mut world = Self {
            headless: true,
            ai: possessor,
            ..Self::new(owner)
        };
        world.input.immediate = true;
        world
    }

    /// The AI that possesses this player's body of `hero`: none for a
    /// human's.
    fn ai_control(&self, graphs: &GraphStore, hero: u64) -> Option<AiControl> {
        let (entity, difficulty) = self.ai?;
        Some(AiControl {
            entity,
            definition: graphs.ai_definitions().definition(hero)?,
            difficulty,
        })
    }

    /// Whether this is an AI player's world.
    pub fn is_headless(&self) -> bool {
        self.headless
    }

    /// He is a dummy bot (`STU_FC3921B1`): his bodies come into the world
    /// at `position` facing `yaw` (1/65536 turns) rather than at his
    /// team's spawn point, where the graph that made him put him, and his
    /// controller carries [`DUMMY_BOT`] from its start.
    pub fn make_dummy_bot(&mut self, position: [f64; 3], yaw: i32) {
        self.placement = Some((position, yaw));
    }

    /// Whether he is a dummy bot ([`Self::make_dummy_bot`]).
    pub fn is_dummy_bot(&self) -> bool {
        self.placement.is_some()
    }

    /// The yaw and pitch (command units) his body faces after its last
    /// move: where the graphs' Teleport or aim limits (Workshop Set and
    /// Start Facing on a dummy bot) turned it. None without a live body.
    pub fn body_facing(&self) -> Option<(i32, i32)> {
        self.body_position()?;
        let pose = self.mover.as_ref()?.pose();
        Some((pose.yaw, pose.pitch))
    }

    /// An AI player's send frame: what a client would get this frame
    /// arrives at once, so his body's lifetime, statescript and pools go on
    /// as a connected player's do. An arrival can make more records ready
    /// (a body's possession after its create), so it repeats while records
    /// are ready, a few times at most.
    pub fn deliver_locally(&mut self, tick: u32, now: Duration) {
        self.prepare_body_updates(tick);
        for _ in 0..4 {
            let ready = self.ready();
            if ready.is_empty() {
                break;
            }
            let records: Vec<Arc<Record>> = ready.iter().map(Ready::tracked).collect();
            let indexes: Vec<usize> = ready.iter().map(|ready| ready.index).collect();
            self.sent(&indexes);
            self.acknowledge(
                DeliveryReport {
                    requeued_reliable: 0,
                    packets: vec![PacketDelivery {
                        sequence: 0,
                        arrived: true,
                        records,
                    }],
                },
                now,
            );
        }
        // What a client would get arrives at once: every bot it has is drawn.
        for &entity in &self.bots {
            if self.created.contains(&entity) {
                self.bot_sights.insert(entity, BotSight::Shown(None));
            }
        }
    }

    /// The player's body takes hero picks: his controller went out and
    /// his entity arrived (server.py `can_handle_game_message`).
    pub fn takes_game_messages(&self) -> bool {
        self.can_handle_game_message()
    }

    /// His living body's health as a share of its most.
    pub fn health_share(&self) -> Option<f64> {
        let [total, most] = self.health_totals()?;
        (most > 0.0).then_some(total / most)
    }

    /// His living body's health and its most.
    pub fn health_totals(&self) -> Option<[f64; 2]> {
        self.body?;
        let vitals = self
            .body_script
            .as_ref()
            .and_then(|script| script.runtime.vitals())
            .or(self.plain_vitals.as_ref())?;
        Some([vitals.total(), vitals.maximum()])
    }

    pub fn clear(&mut self) {
        self.queued.clear();
        self.parts.clear();
        self.created.clear();
        self.bots.clear();
        self.bot_sights.clear();
        self.health_updates.clear();
        self.tag_updates.clear();
        self.bot_tags.clear();
        self.started = None;
        self.presentation_due = false;
        self.mover = None;
        self.teleported = None;
        self.body_script = None;
        self.retained.clear();
        self.possessions = Possessions::default();
        self.in_body_context = false;
        self.stale_after_context = false;
        self.retired_sends.clear();
        self.script_failed = false;
        self.projectile_destroys.clear();
        self.projectile_events.clear();
        self.fields = FieldCopies::default();
        self.server_copies = ServerCopies::default();
        self.input.clear();
        self.shots.clear();
        self.death = None;
        self.plain_vitals = None;
        self.board = BoardDelivery::default();
        self.others.clear();
        self.bot_views.clear();
        self.placed_views.clear();
        self.removed_placed.clear();
        self.mode_entities.clear();
        self.mode_entity_destroys.clear();
        self.placed_made.clear();
        self.spawned_entities.clear();
        self.target_candidates.clear();
        self.pickups.clear();
        self.notices = SwitchNotices::default();
        self.spawn_room = None;
        self.spawn_view = None;
        self.hurt.clear();
        self.controller_script = None;
        self.select_shown = None;
        self.controller_sent = None;
        self.controller_seen = None;
        self.controller_kept = None;
        self.keep_open = false;
        self.multikill_due = false;
    }

    /// This player as the other clients of the room see him this tick. His
    /// body's statescript is projected for observers when `observed`.
    fn player_view<'a>(
        &'a self,
        player: &PlayerAppearance<'a>,
        scene: &'a PreparedScene,
        observed: impl Fn(BodyId) -> bool,
    ) -> PlayerView<'a> {
        let mut view = PlayerView::absent(player);
        let Some(entered) = self.started else {
            return view;
        };
        view.entered = Some(entered);
        view.presented = self.controller.latest_data() != 0;
        view.switch = self.switch;
        view.selected_hero = self.selected_hero();
        view.bodies = self.possession_bodies();
        view.body = possession::BodyParts::current(self).view(scene, &observed);
        view.retained = self
            .retained
            .values()
            .filter_map(|slot| slot.parts().view(scene, &observed))
            .collect();
        view
    }

    /// Queue what [`Others::show`] made for this client; its cards go to the
    /// reliable channel.
    fn apply_shown(&mut self, output: ShowOutput) -> Vec<Message> {
        for (update, delivery) in output.records {
            self.push(Record::new(update, Delivery::Other(delivery)));
        }
        self.notices.waiting.extend(output.switches);
        self.remove_stale();
        output.cards
    }

    /// The bodies of `owner`'s ring this client may still reference
    /// (server.py `body_id_available`): a new body of his takes none of them.
    pub fn retained_bodies(&self, owner: u32, now: Duration) -> impl Iterator<Item = u32> + '_ {
        self.others.retained(owner, now)
    }

    /// notices.py `Notices.update`: a waiting switch goes in a controller
    /// frame of its own once the client has every controller frame sent
    /// before, NOTICE_GAP after the last one. After a notice frame, a plain
    /// frame goes first: it clears the three variables without a line.
    fn send_notices(&mut self, scene: &PreparedScene, tick: u32, now: Duration) -> io::Result<()> {
        if self.notices.waiting.is_empty() || !self.can_handle_game_message() {
            return Ok(());
        }
        if self.controller.data_in_flight()
            || self
                .notices
                .sent_at
                .is_some_and(|at| now < at.saturating_add(NOTICE_GAP))
        {
            return Ok(());
        }
        if self.notices.chunk == Some(self.controller.latest_data()) {
            self.queue_controller(scene, tick, None)?;
        } else {
            let switch = self.notices.waiting.pop_front().expect("waiting switch");
            self.queue_controller(scene, tick, Some(switch.kept))?;
            self.notices.chunk = Some(self.controller.latest_data());
        }
        self.notices.sent_at = Some(now);
        Ok(())
    }

    /// The player eliminated `victim` (of body definition `victim_body`)
    /// with a hit tagged `tags` at world tick `tick`: `0093.025` to his
    /// body, whose `01CA` (rid221) says his elimination line 1.2 s later
    /// ([`Self::take_voice_lines`]), and to his controller's `0215`
    /// ([`crate::announcer`]), unless `0215` rid15 leaves the victim out
    /// (his own body, or one tagged `06AD`/`031D`:
    /// [`crate::announcer::counted_victim`]). A pulse of its st21 sends a
    /// controller frame. A script fault stops the script; the controller's
    /// multikills stop with it.
    ///
    /// The body's copy carries `0015` the victim, `0012` the killer (his
    /// body), `0091` `final_blow` (off for an elimination credited for
    /// damage before another player's killing blow,
    /// [`crate::combat::kill_credit`]: `01CA` rid221 then says no line),
    /// and the killing hit's tags as `003D` and `0355` (`01CA` tests `0355`
    /// for the melee tag `0302`; assumption: both name the killing hit's
    /// tags). The body learns the victim's authored target tags first:
    /// `01CA` rid210 skips victims tagged `047F`, `003A` or `02CB` (on no
    /// hero or Training Bot body).
    pub fn eliminated(
        &mut self,
        graphs: &GraphStore,
        tick: u32,
        victim: u32,
        victim_body: Option<u64>,
        tags: &DamageTags,
        final_blow: bool,
    ) {
        let killer = self.body.map_or(self.owner, |body| body.id.entity);
        if victim == killer {
            return;
        }
        let failure = self
            .body_script
            .as_mut()
            .filter(|script| script.id.entity == killer)
            .and_then(|script| {
                let victim_tags = victim_body
                    .and_then(|body| graphs.bodies().get(&body))
                    .and_then(|body| body.target_tags.clone())
                    .unwrap_or_default();
                script.runtime.set_victim_tags(victim, victim_tags);
                let parameters = Variables::from([
                    (0x15, ScriptValue::Entity(victim)),
                    (0x12, ScriptValue::Entity(killer)),
                    (0x91, ScriptValue::Bool(final_blow)),
                    (0x3d, tags.to_value()),
                    (0x355, tags.to_value()),
                ]);
                script
                    .runtime
                    .receive_message(0, lucy_script::controller::ELIMINATION, parameters)
                    .err()
            });
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
        if !crate::announcer::counted_victim(graphs, victim_body) {
            return;
        }
        let Some(script) = &mut self.controller_script else {
            return;
        };
        let before = script.multikill();
        match script.eliminated(tick, victim, killer, final_blow) {
            Ok(()) => self.multikill_due |= script.multikill() != before,
            Err(error) => {
                eprintln!("controller script of {:08X} stopped ({error})", self.owner);
                self.controller_script = None;
            }
        }
    }

    /// A multikill pulse goes out at once in a controller frame
    /// ([`crate::announcer`]).
    fn send_multikills(&mut self, scene: &PreparedScene, tick: u32) -> io::Result<()> {
        if !std::mem::take(&mut self.multikill_due)
            || self.headless
            || self.controller.latest_data() == 0
        {
            return Ok(());
        }
        self.queue_controller(scene, tick, None)
    }

    /// A controller frame once what it shows of hero select changed: the
    /// script's `288B` after a request or on its own (st95 closes the screen
    /// once the picked hero's body lives; st98 when the player may no longer
    /// pick), the hero he plays, the skin selector; or once anything else
    /// it carries changed ([`Self::controller_changed`]).
    fn send_hero_select(&mut self, scene: &PreparedScene, tick: u32) -> io::Result<()> {
        if self.headless || !self.can_handle_game_message() {
            return Ok(());
        }
        self.advance_controller(tick);
        let shown = self
            .select_input(scene.controller().practice())
            .map(|(shown, _)| shown);
        if shown.is_some() && (shown != self.select_shown || self.controller_changed(scene)) {
            self.queue_controller(scene, tick, None)?;
        }
        Ok(())
    }

    /// Whether the controller script's projection differs from the last
    /// controller frame's. The client restores its own controller to that
    /// frame at an owner rollback without running the controller's switches
    /// again, so a state the server's script began since (the Training
    /// Partner console's scope 126 st13 → st33, which hides the HUD while the
    /// picker is open) has to reach it: until then each rollback ended the
    /// client's own st33. Projected only when the snapshot's revision moved.
    fn controller_changed(&mut self, scene: &PreparedScene) -> bool {
        if self.controller.resend_due() {
            return true;
        }
        let Some(sent) = &self.controller_sent else {
            return false;
        };
        let Some((script, revision)) = self
            .controller_script
            .as_ref()
            .and_then(|script| Some((script, script.snapshot()?.revision())))
        else {
            return false;
        };
        if self.controller_seen == Some(revision) {
            return false;
        }
        self.controller_seen = Some(revision);
        let Some((_, input)) = self.select_input(scene.controller().practice()) else {
            return false;
        };
        scene
            .controller()
            .controller_projection(script, input, &mut self.controller_kept)
            .is_ok_and(|projected| projected != *sent)
    }

    /// An owner chunk with only the command frame the server has of the
    /// player (`BodyStream::owner_ack`), every 100 ms once the controller's data
    /// has arrived, body or not. Without one the client's controller host
    /// keeps each prediction it journals for 40 frames, then rolls back and
    /// replays by itself (`0x7FF78991B200`); that rollback undid the begin
    /// of the client-made hero preview `2906`'s st2, so a preview made in
    /// hero select before the first body never went away
    /// (`refs/reports/ControllerWorld.md`, "the auto-picked preview").
    fn send_controller_ack(&mut self, tick: u32, now: Duration) {
        if self.headless || self.controller_script.is_none() {
            return;
        }
        let newest = self.command_ack(tick);
        match self.controller.owner_ack(now, Some(newest)) {
            Ok(Some(chunk)) => self.push(Record::script(chunk, false)),
            Ok(None) => {}
            Err(error) => eprintln!("controller ack of {:08X} not sent ({error})", self.owner),
        }
    }

    /// The controller script's world facts the server keeps (component 74
    /// field 6, the body's dead flag, the body's variables its graphs
    /// read), then its clock at `tick`. A fault stops it.
    fn advance_controller(&mut self, tick: u32) {
        let (may_pick, dead) = (self.may_change_hero(), self.death.is_some());
        let Some(script) = &mut self.controller_script else {
            return;
        };
        script.set_may_pick(may_pick);
        script.set_body_dead(dead);
        let body = self
            .body_script
            .as_ref()
            .filter(|body| self.body.is_some_and(|current| current.id == body.id));
        let synced = script.sync_body_variables(|id| {
            body.map_or(ScriptValue::Null, |body| body.runtime.entity_variable(id))
        });
        if let Err(error) = synced.and_then(|()| script.advance(tick).map(drop)) {
            eprintln!("controller script of {:08X} stopped ({error})", self.owner);
            self.controller_script = None;
        }
        self.after_controller();
    }

    /// What the controller's graphs did outside the controller, after each
    /// run: the scopes they opened or closed ([`Self::apply_controller_scopes`]),
    /// the body moves ([`Self::apply_body_moves`]) and the body's
    /// cooldowns ([`Self::apply_cooldowns`]).
    fn after_controller(&mut self) {
        self.apply_controller_scopes();
        self.apply_body_moves();
        self.apply_cooldowns();
    }

    /// The controller's graphs set cooldowns of the current body's
    /// abilities (a Workshop Set Ability Cooldown's scope, `STU_FFF26F80`):
    /// its script writes them at once, so the abilities and the owner's
    /// next frame have them.
    fn apply_cooldowns(&mut self) {
        let Some(script) = &mut self.controller_script else {
            return;
        };
        let cooldowns = script.take_cooldowns();
        for cooldown in cooldowns {
            if self.current_body() != Some(cooldown.body) {
                continue;
            }
            let written = self.body_script.as_mut().map(|script| {
                script
                    .runtime
                    .set_ability_cooldown(cooldown.button, cooldown.value)
            });
            if let Some(Err(error)) = written {
                self.drop_failed_script(&error.to_string());
            }
        }
    }

    /// The controller's scope states opened or closed scope instances: on
    /// his current body at once (the Workshop's Set … Enabled stacks
    /// `#9535e`, `#9538e`, `#9743e` … there, `1D42`/`1D43`/`1F30`), the
    /// opened instance going back to its scope state for its frame record;
    /// on another entity through the match ([`Self::take_scope_changes`]).
    /// A body whose script hasn't started yet takes none: the scope state
    /// asks again each tick until one opens.
    fn apply_controller_scopes(&mut self) {
        let Some(script) = &mut self.controller_script else {
            return;
        };
        let changes = script.take_scope_changes();
        for change in changes {
            let target = change.target();
            if self.current_body() != Some(target) {
                self.controller_scopes.push(change);
                continue;
            }
            if !self.takes_body_message(target) {
                continue;
            }
            let opened = self
                .body_script
                .as_mut()
                .map(|script| script.runtime.change_scope(&change));
            let instance = match opened {
                Some(Ok(Some(instance))) => instance,
                Some(Err(error)) => {
                    self.drop_failed_script(&error.to_string());
                    continue;
                }
                _ => continue,
            };
            if let (ScopeChange::Open { source, .. }, Some(script)) =
                (&change, &mut self.controller_script)
            {
                script.scope_opened(*source, target, instance);
            }
        }
    }

    /// The controller's graphs put the current body somewhere (a Workshop
    /// Teleport's scope, `STU_CFCE55DC`): the mover takes it now, facing
    /// the graph's direction when it gave one, and corrects the owner's
    /// client with it; its raised discontinuity counter makes the client
    /// take it without replaying its commands
    /// (`lucy_physics::mover::correction`). A body that keeps a
    /// correction history sends the poses of the frames after it
    /// ([`CorrectionHistory::discontinue`]); another sends this pose
    /// ([`Self::send_frame`]). Either waits for the body's create and for
    /// a packet of the pose's frame: the mover runs the client's commands,
    /// whose frames lead the server's. Retail's owner correction for it is
    /// Workshop.md's inference.
    fn apply_body_moves(&mut self) {
        let Some(script) = &mut self.controller_script else {
            return;
        };
        let moves = script.take_body_moves();
        let body = self.body.map(|body| body.id.entity);
        for body_move in moves
            .into_iter()
            .filter(|body_move| Some(body_move.body) == body)
        {
            let yaw = body_move
                .facing
                .map(|[x, _, z]| (x.atan2(z) * 65_536.0 / std::f64::consts::TAU).round() as i32);
            self.teleport_current(body_move.position, yaw);
        }
    }

    /// The current body's mover goes to `position` (facing `yaw` when
    /// given) and the owner's client is corrected to it
    /// ([`Self::apply_body_moves`]).
    fn teleport_current(&mut self, position: [f64; 3], yaw: Option<i32>) {
        let Some(mover) = self.mover.as_mut() else {
            return;
        };
        mover.teleport(position, yaw);
        let mut pose = mover.record();
        // A dead body's script still consumes commands while its mover
        // stands. Its teleport belongs to that current command clock, not
        // the mover's old frame at death.
        pose.frame = self.input.processed.or(pose.frame);
        let history = self.body_script.as_mut().and_then(|script| {
            let tail = RECORD_TAIL_MS.div_ceil(script.runtime.frame_ms());
            script.corrections.as_mut().map(|history| (history, tail))
        });
        match history {
            Some((history, tail)) => {
                history.discontinue(pose.frame.map_or(0, |frame| frame + 1), tail);
            }
            None => self.teleported = Some(pose),
        }
    }

    /// The client's hero select request to the controller script's `288B`
    /// at `tick`; its state after, none without a script.
    fn select_request(&mut self, tick: u32, request: SelectRequest) -> Option<HeroSelectState> {
        self.advance_controller(tick);
        let script = self.controller_script.as_mut()?;
        match script.hero_select(tick, request) {
            Ok(state) => state,
            Err(error) => {
                eprintln!("controller script of {:08X} stopped ({error})", self.owner);
                self.controller_script = None;
                None
            }
        }
    }

    /// What a controller frame shows of hero select now, and the frame's
    /// input besides the script (`crate::controller` module notes): shown
    /// open while `288B` has it open or [`Self::keep_open`]; the skin
    /// selector (`288B`'s #25377) while open as heroes assemble; the
    /// assemble title hidden in the Practice Range only. Not in the
    /// Practice Range: its mode graph `13C0` holds no `0692`, so `288B`
    /// st35 never sets #25377 there, and the client's st38 says Athena's
    /// hero select line (`0918` → `03F2` VoiceStimulus `0168.078`) each
    /// time #25377 turns on. Where the mode graph drives the match
    /// ([`Self::set_mode_graph`]) the skin selector is `288B`'s own: its
    /// st32-st35 set #25377 while the graph holds `0692` (`0F4A` st9).
    fn select_input(&self, practice: bool) -> Option<(SelectShown, ControllerFrame)> {
        let state = self.controller_script.as_ref()?.hero_select_state()?;
        let open = state.open || self.keep_open;
        let graph = self.mode_graph && !practice;
        let skins = !graph && open && self.assembling;
        let hero = self.body.map(|body| body.hero);
        Some((
            SelectShown {
                open,
                pick: state.pick,
                skins,
                hero,
            },
            ControllerFrame {
                keep_open: self.keep_open,
                skins: (!graph).then_some(skins),
                hide_assemble: practice,
                notice: None,
                hero,
            },
        ))
    }

    /// This player's controller and team, as another's controller script
    /// knows it; none without a script.
    pub fn controller_team(&self) -> Option<(u32, i64)> {
        let script = self.controller_script.as_ref()?;
        Some((script.entity(), script.team()?))
    }

    /// A message to the player's controller (or to every entity) at `tick`
    /// (`players`: the room's controllers and teams): his controller
    /// script takes it.
    fn receive_controller_message(
        &mut self,
        tick: u32,
        players: &[(u32, i64)],
        message: &GameMessage,
    ) {
        self.advance_controller(tick);
        let owner = self.owner;
        let Some(script) = &mut self.controller_script else {
            return;
        };
        script.set_players(
            players
                .iter()
                .copied()
                .filter(|&(controller, _)| controller != owner)
                .collect(),
        );
        if let Err(error) = script.receive_from(tick, message) {
            eprintln!("controller script of {owner:08X} stopped ({error})");
            self.controller_script = None;
            return;
        }
        if let Some(hero) = script.forced_hero() {
            self.forced_hero = Some(hero);
        }
    }

    /// Queues `record`: whole, or in parts when its chunk is too big for a
    /// datagram (`parts.rs`).
    fn push(&mut self, record: Record) {
        let entity = record.update.entity;
        match self.parts.split(record) {
            Ok(records) => self.queued.extend(records),
            Err(error) => eprintln!("a record of {entity:08X} not sent ({error})"),
        }
    }

    pub fn world_started(&self) -> bool {
        self.started.is_some()
    }

    /// When this client came to the match, as the scripts' clock has it
    /// (the start of its world's first tick): a pulse from then on is new
    /// to it, an older one isn't ([`lucy_script::snapshot::Seen`]).
    fn watched_from_ms(&self) -> u64 {
        self.started
            .map_or(u64::MAX, |tick| u64::from(tick) * FRAME_MS)
    }

    pub fn identity_ready(&self, entity: u32) -> bool {
        self.world_started() && self.created.contains(&entity)
    }

    /// Whether this client's command at `frame` was made with bot `entity`
    /// on its screen, so his shot or melee then can strike it: its create
    /// arrived, a datagram with its first movement record arrived (the
    /// client places a mover only from its movement records; Prometheus
    /// (0.8 beta, facts only): the movement-state history alone places it,
    /// not component 1), and the command came in a later datagram than the
    /// one that said so. Before, the server let a respawned bot be hit as
    /// soon as its create arrived, while the client showed nothing there.
    /// Beyond Python (server.py `combat_identity_ready` alone). A rewind
    /// of the targets to the shooter's view would place the bot by its
    /// history instead.
    pub fn bot_shown(&self, entity: u32, frame: u32) -> bool {
        self.bot_drawn(entity)
            .is_some_and(|from| from.is_none_or(|from| (frame.wrapping_sub(from) as i32) > 0))
    }

    /// The frame after which this client's commands were made with bot
    /// `entity` drawn (none: all of them); none while he doesn't have it
    /// drawn ([`Self::bot_shown`]).
    fn bot_drawn(&self, entity: u32) -> Option<Option<u32>> {
        if !self.identity_ready(entity) {
            return None;
        }
        match self.bot_sights.get(&entity) {
            Some(&BotSight::Shown(from)) => Some(from),
            _ => None,
        }
    }

    /// The client's ACK window of a datagram (`ack`, `ack_bits`), for the
    /// bots' first movement records ([`WorldDelivery::bot_shown`]): their
    /// datagram arrived, or was lost and the next record's counts.
    pub fn acknowledge_movement(&mut self, ack: u32, ack_bits: u64) {
        self.bot_sights.retain(|&entity, sight| match *sight {
            BotSight::Sent(sequence) => match delivery(sequence, ack, ack_bits) {
                Some(true) => {
                    tracing::debug!(
                        target: "lucy::join",
                        entity = format_args!("{entity:08X}"),
                        sequence,
                        "bot's first movement record arrived"
                    );
                    *sight = BotSight::Arrived;
                    true
                }
                Some(false) => false,
                None => true,
            },
            _ => true,
        });
    }

    pub fn mode_ready(&self) -> bool {
        self.mode.arrived()
    }

    #[cfg(test)]
    pub fn health_pending(&self, entity: u32) -> bool {
        self.health_updates.contains_key(&entity)
    }

    pub fn queue_health(&mut self, update: EntityUpdate) {
        let entity = update.entity;
        let live_bot = self.bots.contains(&entity);
        let live_body = self.body.is_some_and(|body| {
            body.id.entity == entity
                && self.bodies.get(&entity) == Some(&(body.id.generation, Lifetime::Live))
        });
        if !live_bot && !live_body && !self.spawned_entities.contains(&entity) {
            return;
        }
        self.health_revision = self.health_revision.wrapping_add(1);
        let revision = self.health_revision;
        self.health_updates.insert(entity, revision);
        self.remove_stale();
        self.push(Record::new(update, Delivery::Health { revision }));
    }

    /// The current body's or a live bot's target tags at `revision` for
    /// this client, superseding the ones not yet delivered; they wait for
    /// the entity's create.
    fn queue_tags(&mut self, entity: u32, revision: u64, tags: WorldComponent) {
        let live_bot = self.bots.contains(&entity);
        let live_body = self.body.is_some_and(|body| {
            body.id.entity == entity
                && self.bodies.get(&entity) == Some(&(body.id.generation, Lifetime::Live))
        });
        if !live_bot && !live_body {
            return;
        }
        self.tag_updates.insert(entity, revision);
        self.remove_stale();
        self.push(Record::new(
            EntityUpdate {
                entity,
                operation: Some(Operation::Update(vec![tags])),
                ..EntityUpdate::default()
            },
            Delivery::Tags { revision },
        ));
    }

    /// The server placeables' frames this client doesn't have yet, for the
    /// placeables whose create arrived (placed_script.rs). A removed
    /// placeable (a mode graph's `STU_A3DC6A25`, or a health pack's own
    /// `STU_523EE38D`) gets no more frames, and its create no more sends;
    /// a client that has it gets its destroy (the client runs no
    /// `STU_523EE38D`). Then the entities the placeables' graphs made (a
    /// health pack's visual), as the mode entity's ([`Self::update_made`]).
    pub fn update_placed(&mut self, scene: &PreparedScene) {
        if self.started.is_none() {
            return;
        }
        let mut removed = false;
        for &entity in scene.removed_placeables() {
            if self.removed_placed.insert(entity) {
                self.placed_views.forget(entity);
                removed = true;
                if self.created.remove(&entity) {
                    self.mode_entity_destroys.insert(entity);
                    self.push(Record::new(
                        EntityUpdate {
                            entity,
                            operation: Some(Operation::Destroy),
                            ..EntityUpdate::default()
                        },
                        Delivery::ModeEntity { destroy: true },
                    ));
                }
            }
        }
        if removed {
            self.remove_stale();
        }
        let scripts = scene.placed_scripts();
        let encoder = scripts.encoder();
        self.queue_placed(encoder.as_ref(), scripts.frames());
        let made: Vec<MadeView<'_>> = scripts.made().collect();
        self.update_made(MadeBy::Placeables, encoder.as_ref(), &made);
    }

    /// The entities the mode entity's graphs made (the Workshop's effects
    /// and icons, [`ModeRunner::created`]) on this client, once its world
    /// started ([`Self::update_made`]).
    pub fn update_mode_entities(&mut self, mode: &ModeRunner) {
        let _replicate = lucy_core::phase::enter(lucy_core::phase::Phase::Replicate);
        if !self.world_started() {
            return;
        }
        let made: Vec<MadeView<'_>> = mode
            .created()
            .map(|made| MadeView {
                entity: made.entity.entity,
                definition: made.entity.definition,
                position: made.entity.position,
                frame: made.frame(),
                create: None,
            })
            .collect();
        self.update_made(MadeBy::Mode, mode.encoder().as_ref(), &made);
    }

    pub fn update_spawned_entities(&mut self, spawned: &crate::spawned::SpawnedEntities) {
        if !self.world_started() {
            self.spawned_movement.clear();
            return;
        }
        let made: Vec<_> = spawned
            .replicated_actors()
            .map(|actor| MadeView {
                entity: actor.entity,
                definition: actor.creation.definition,
                position: actor.world.position,
                frame: actor.projected_frame(),
                create: Some(&actor.create),
            })
            .collect();
        self.update_made(MadeBy::Spawned, Some(&spawned.encoder()), &made);
    }

    /// The entities a graph made, as they are now: a create for each new
    /// one (its definition where the graph put it), its frames once the
    /// create arrived and whenever they change (as a server placeable's,
    /// on the entity's own stream), a destroy for each that went.
    /// `encoder` is their frames'.
    fn update_made(
        &mut self,
        by: MadeBy,
        encoder: Option<&SnapshotEncoder<'_>>,
        made: &[MadeView<'_>],
    ) {
        if matches!(by, MadeBy::Spawned) {
            self.spawned_movement.clear();
            self.spawned_movement.extend(
                made.iter()
                    .filter_map(|made| Some((made.entity, made.create?.movement?))),
            );
        }
        let known = match by {
            MadeBy::Mode => &self.mode_entities,
            MadeBy::Placeables => &self.placed_made,
            MadeBy::Spawned => &self.spawned_entities,
        };
        let gone: Vec<u32> = known
            .iter()
            .copied()
            .filter(|&entity| !made.iter().any(|made| made.entity == entity))
            .collect();
        for entity in gone {
            match by {
                MadeBy::Mode => self.mode_entities.remove(&entity),
                MadeBy::Placeables => self.placed_made.remove(&entity),
                MadeBy::Spawned => self.spawned_entities.remove(&entity),
            };
            self.created.remove(&entity);
            self.placed_views.forget(entity);
            self.mode_entity_destroys.insert(entity);
            self.remove_stale();
            self.push(Record::new(
                EntityUpdate {
                    entity,
                    operation: Some(Operation::Destroy),
                    ..EntityUpdate::default()
                },
                Delivery::ModeEntity { destroy: true },
            ));
        }
        for made in made {
            let new = match by {
                MadeBy::Mode => self.mode_entities.insert(made.entity),
                MadeBy::Placeables => self.placed_made.insert(made.entity),
                MadeBy::Spawned => self.spawned_entities.insert(made.entity),
            };
            if !new {
                continue;
            }
            self.mode_entity_destroys.remove(&made.entity);
            let create = made.create.cloned().unwrap_or_else(|| {
                let mut create = Create::new(made.definition, Vec::new());
                create.position = made.position.map(|part| part as f32);
                create
            });
            self.push(Record::new(
                EntityUpdate {
                    entity: made.entity,
                    operation: Some(Operation::Create(Box::new(create))),
                    ..EntityUpdate::default()
                },
                Delivery::ModeEntity { destroy: false },
            ));
        }
        self.queue_placed(
            encoder,
            made.iter()
                .filter_map(|made| Some((made.entity, made.frame?))),
        );
    }

    /// What this client lacks of `frames`, made with `encoder`.
    fn queue_placed<'a>(
        &mut self,
        encoder: Option<&SnapshotEncoder<'_>>,
        frames: impl Iterator<Item = (u32, &'a ProjectedFrame)>,
    ) {
        let Some(encoder) = encoder else {
            return; // no script runs, so there are no frames
        };
        let created = |entity| self.created.contains(&entity);
        let watched_from_ms = self.watched_from_ms();
        for chunk in self
            .placed_views
            .update(encoder, frames, created, watched_from_ms)
        {
            self.push(Record::new(
                chunk.update,
                Delivery::Placed { last: chunk.last },
            ));
        }
    }

    /// The training bots' statescript on this client this tick: their first
    /// frames, the room's live, death and revive frames, what this client's
    /// ACKs made due and the practice nameplates
    /// (server.py `queue_bot_live`, `queue_bot_death`, `_flush_bot_frames`,
    /// `_flush_bot_nameplates`); then each bot's target tags (component 76)
    /// that changed since this client was given them, as for a player's
    /// body.
    pub fn update_bots(&mut self, scene: &PreparedScene, events: &[BotEvent], tick: u32) {
        if self.started.is_none() {
            return;
        }
        let live: Vec<u32> = self.bots.iter().copied().collect();
        let mut views = std::mem::take(&mut self.bot_views);
        let identity = |entity: u32| self.combat_identity_ready(entity);
        let context = BotViewContext {
            tick,
            mode_ready: self.mode_ready(),
            identity: &identity,
            live: &live,
            watched_from_ms: self.watched_from_ms(),
        };
        let chunks = views.update(scene.bot_scripts(), events, &context);
        // A bot registered after its create already arrived (a fast
        // ACK between ticks) may send its first frame at once.
        for &entity in live.iter().filter(|&entity| self.created.contains(entity)) {
            views.create_arrived(entity);
        }
        self.bot_views = views;
        for chunk in chunks {
            self.push(Record::new(
                chunk.update,
                Delivery::BotFrames { last: chunk.last },
            ));
        }
        for entity in live {
            let Some((revision, tags)) = scene.bot_scripts().tags(entity) else {
                continue;
            };
            if self.bot_tags.insert(entity, revision) != Some(revision) {
                self.queue_tags(entity, revision, tags.clone());
            }
        }
    }

    /// The client's retained statescript stream of the bot, even before
    /// its baseline arrived (server.py `bot_stream`).
    pub fn bot_stream(&self, entity: u32) -> Option<&BodyStream<ProjectedSnapshot>> {
        self.bot_views.stream(entity)
    }

    fn current(&self, record: &Record) -> bool {
        record.part.is_none_or(|part| self.parts.current(part)) && self.delivery_current(record)
    }

    /// Whether `record`'s delivery still has to reach the client, its
    /// parts aside.
    fn delivery_current(&self, record: &Record) -> bool {
        let entity = record.update.entity;
        match record.delivery {
            Delivery::Baseline => !self.removed_placed.contains(&entity),
            Delivery::Script { last, close: false } => self.controller.queued(last),
            Delivery::BotCreate => self.bots.contains(&entity),
            Delivery::Health { revision } => self.health_updates.get(&entity) == Some(&revision),
            Delivery::Tags { revision } => self.tag_updates.get(&entity) == Some(&revision),
            Delivery::Board { revision } => self.board.revision == revision,
            Delivery::SpawnFlag { revision } => self.spawn_flag.1 == revision,
            Delivery::Filter { revision } => self.filter_revision(entity) == Some(revision),
            Delivery::Script { last, close: true } => {
                self.controller.queued(last) && last == self.controller.latest_data()
            }
            Delivery::Mode { last, .. } => self.mode.current(last),
            Delivery::CreateBody(id) => {
                self.bodies.get(&id.entity) == Some(&(id.generation, Lifetime::Live))
            }
            Delivery::DestroyBody(id) => {
                self.bodies.get(&id.entity) == Some(&(id.generation, Lifetime::Retiring))
            }
            Delivery::Possession(id) => self.body.is_some_and(|body| body.id == id),
            Delivery::BodyScript { id, .. } => self.script_for(id).is_some(),
            Delivery::ProjectileConfirm { id, token } => self
                .script_for(id)
                .and_then(|script| script.projectiles.as_ref())
                .is_some_and(|projectiles| projectiles.confirmation_current(token, entity)),
            Delivery::ProjectileDestroy { id, token } => {
                self.projectile_destroys.get(&entity) == Some(&(id, token))
            }
            Delivery::ProjectileFrame {
                id, token, serial, ..
            } => self
                .script_for(id)
                .and_then(|script| script.projectiles.as_ref())
                .is_some_and(|owner| owner.frame_current(token, entity, serial)),
            Delivery::Other(other) => self.others.current(other, entity),
            Delivery::Field(field) => self.fields.current(field, entity),
            Delivery::BotFrames { last } => self.bot_views.current(entity, last),
            Delivery::BotSeen(seen) => self.bot_views.seen_current(seen, entity),
            Delivery::ServerSeen(seen) => self.server_copies.current(seen, entity),
            Delivery::Placed { last } => self.placed_views.current(entity, last),
            Delivery::ModeEntity { destroy: false } => {
                self.mode_entities.contains(&entity)
                    || self.placed_made.contains(&entity)
                    || self.spawned_entities.contains(&entity)
            }
            Delivery::ModeEntity { destroy: true } => self.mode_entity_destroys.contains(&entity),
        }
    }

    pub fn acknowledge(&mut self, report: DeliveryReport<Arc<Record>>, now: Duration) {
        if self.started.is_none() {
            return;
        }
        let mut retry = Vec::new();
        let traced = tracing::enabled!(target: "lucy::join", tracing::Level::DEBUG);
        for packet in report.packets {
            for record in packet.records {
                if !self.current(&record) {
                    continue;
                }
                let (record, lost_part) = match record.part {
                    None => (record, None),
                    Some(part) => match self.parts.delivered(part, packet.arrived) {
                        PartOutcome::Waiting => continue,
                        PartOutcome::Arrived(first) => (first, None),
                        PartOutcome::Lost => (record, Some(part)),
                    },
                };
                if let Some(kind) = traced.then(|| self.join_kind(&record)).flatten() {
                    tracing::debug!(
                        target: "lucy::join",
                        sequence = packet.sequence,
                        arrived = packet.arrived,
                        entity = format_args!("{:08X}", record.update.entity),
                        kind,
                        "record acknowledged"
                    );
                }
                let retried = retry.len();
                match (packet.arrived, record.delivery) {
                    (arrived, Delivery::BodyScript { id, last, .. }) => {
                        let script = self.script_for_mut(id).expect("current body stream");
                        tracing::debug!(
                            target: "lucy::owner",
                            chunk = last,
                            arrived,
                            "owner frame acknowledged"
                        );
                        let delivery = if arrived {
                            script.stream.arrived(last)
                        } else {
                            script.stream.lost(last)
                        };
                        if let Some((projectiles, arrived)) =
                            script.projectiles.as_mut().zip(delivery.owner_report)
                        {
                            projectiles.owner_arrival(last, arrived);
                        }
                        if delivery.retry {
                            retry.push(record);
                        }
                    }
                    (arrived, Delivery::Other(other)) => {
                        let entity = record.update.entity;
                        if self.others.delivered(other, entity, arrived, now) {
                            retry.push(record);
                        }
                    }
                    (arrived, Delivery::ServerSeen(seen)) => {
                        let entity = record.update.entity;
                        if self.server_copies.delivered(seen, entity, arrived) {
                            retry.push(record);
                        }
                    }
                    (
                        arrived,
                        Delivery::ProjectileFrame {
                            id, token, last, ..
                        },
                    ) => {
                        if arrived {
                            self.script_for_mut(id)
                                .and_then(|script| script.projectiles.as_mut())
                                .expect("current projectile frame tracker")
                                .frame_arrived(token, record.update.entity, last);
                        } else {
                            retry.push(record);
                        }
                    }
                    (arrived, Delivery::BotSeen(seen)) => {
                        let entity = record.update.entity;
                        if self.bot_views.seen_delivered(seen, entity, arrived) {
                            retry.push(record);
                        }
                    }
                    (arrived, Delivery::BotFrames { last }) => {
                        let entity = record.update.entity;
                        if self.bot_views.delivered(entity, last, arrived) {
                            retry.push(record);
                        }
                    }
                    (arrived, Delivery::Mode { last }) => {
                        if self.mode.delivered(last, arrived) {
                            retry.push(record);
                        }
                    }
                    (false, Delivery::Script { last, .. }) => {
                        if self.controller.lost(last).retry {
                            retry.push(record);
                        }
                    }
                    (false, _) => retry.push(record),
                    (true, Delivery::Baseline) => {
                        // A server placeable's create (`Operation::Placeable`)
                        // counts too: its statescript frames wait for it
                        // (`update_placed`).
                        if matches!(
                            record.update.operation,
                            Some(Operation::Create(_) | Operation::Placeable(..))
                        ) {
                            self.created.insert(record.update.entity);
                        }
                    }
                    (true, Delivery::BotCreate) => {
                        self.created.insert(record.update.entity);
                        self.bot_views.create_arrived(record.update.entity);
                    }
                    (
                        true,
                        Delivery::Board { .. }
                        | Delivery::SpawnFlag { .. }
                        | Delivery::Filter { .. },
                    ) => {}
                    (true, Delivery::Health { .. }) => {
                        self.health_updates.remove(&record.update.entity);
                    }
                    (true, Delivery::Tags { .. }) => {
                        self.tag_updates.remove(&record.update.entity);
                    }
                    (true, Delivery::CreateBody(id)) => {
                        self.created.insert(id.entity);
                        if let Some(script) = self.script_for_mut(id) {
                            script.stream.create_arrived();
                        }
                    }
                    (true, Delivery::Possession(id)) => self.bound = Some(id),
                    (true, Delivery::DestroyBody(id)) => {
                        self.bodies.insert(
                            id.entity,
                            (
                                id.generation,
                                Lifetime::ReusableAt(now.saturating_add(BODY_REUSE_DELAY)),
                            ),
                        );
                    }
                    (true, Delivery::ProjectileConfirm { id, token }) => {
                        self.script_for_mut(id)
                            .and_then(|script| script.projectiles.as_mut())
                            .expect("current projectile tracker")
                            .create_arrived(token, record.update.entity);
                    }
                    (true, Delivery::ProjectileDestroy { .. }) => {
                        self.projectile_destroys.remove(&record.update.entity);
                    }
                    (true, Delivery::Field(FieldDelivery::Create)) => {
                        // projectiles.py `FieldArrived`: the field's frame.
                        match self.fields.created(record.update.entity) {
                            Ok(Some((update, field))) => {
                                self.push(Record::new(update, Delivery::Field(field)))
                            }
                            Ok(None) => {}
                            Err(error) => eprintln!(
                                "Biotic Field {:08X}'s frame failed ({error})",
                                record.update.entity
                            ),
                        }
                    }
                    (true, Delivery::Field(FieldDelivery::Frame { last })) => {
                        self.fields.frame_arrived(record.update.entity, last);
                    }
                    (true, Delivery::Field(FieldDelivery::Destroy)) => {
                        self.fields.destroy_arrived(record.update.entity);
                    }
                    (arrived, Delivery::Placed { last }) => {
                        let entity = record.update.entity;
                        if self.placed_views.delivered(entity, last, arrived) {
                            retry.push(record);
                        }
                    }
                    (true, Delivery::ModeEntity { destroy: false }) => {
                        self.created.insert(record.update.entity);
                    }
                    (true, Delivery::ModeEntity { destroy: true }) => {
                        self.mode_entity_destroys.remove(&record.update.entity);
                    }
                    (true, Delivery::Script { last, .. }) => {
                        let baseline_pending = self.controller.base().is_none();
                        if self.controller.arrived(last).advanced && baseline_pending {
                            // Recheck changes that accumulated while the first
                            // full frame awaited its acknowledged baseline.
                            self.controller_seen = None;
                        }
                    }
                }
                // A lost part that won't go again: nor will its record.
                if let Some(part) = lost_part.filter(|_| retry.len() == retried) {
                    self.parts.give_up(part);
                }
            }
        }
        if !retry.is_empty() {
            retry.append(&mut self.queued);
            self.queued = retry;
            self.remove_stale();
        }
    }

    fn remove_stale(&mut self) {
        if self.in_body_context {
            self.stale_after_context = true;
            return;
        }
        let mut queued = std::mem::take(&mut self.queued);
        queued.retain(|record| self.current(record));
        self.queued = queued;
        let mut parts = std::mem::take(&mut self.parts);
        parts.retain(|first| self.delivery_current(first));
        self.parts = parts;
    }

    /// The records a player's body, view and HUD depend on, named for the
    /// `lucy::join` trace.
    fn join_kind(&self, record: &Record) -> Option<&'static str> {
        Some(match record.delivery {
            Delivery::Baseline if matches!(record.update.operation, Some(Operation::Create(_))) => {
                "create"
            }
            Delivery::CreateBody(_) => "body create",
            Delivery::Possession(_) => "possession",
            Delivery::DestroyBody(_) => "body destroy",
            Delivery::BodyScript { delta: false, .. } => "owner full frame",
            Delivery::BotCreate => "bot create",
            Delivery::Script { close: true, .. } => "controller frame (close)",
            Delivery::Script { .. } => "controller frame",
            Delivery::Mode { .. } => "mode frame",
            _ => return None,
        })
    }

    /// The queued records a datagram may carry now, in the order it takes
    /// them: queue order (a record follows its prerequisites), except the
    /// owner delta of the client's own body, which goes first once his
    /// possession arrived. It carries the command frame his prediction is
    /// checked at, and the volleys that frame introduced
    /// (`OwnerProjectiles::owner_sent`); a datagram over its budget drops
    /// its last records, and the next tick's delta replaces an unsent one at
    /// a later command frame. Queued last, it lost the datagram to the
    /// Range's once-a-second full mode frame (about 940 bytes): a volley
    /// shot at frame f was introduced at f + 1, so its ids of both frames
    /// were confirmed (Echo's Tri-Shot came as six bolts).
    pub(crate) fn ready(&self) -> Vec<Ready<'_>> {
        let body = self.body.map(|body| body.id);
        let mut created = body.is_none_or(|id| self.created.contains(&id.entity));
        let mut bound = body == self.bound;
        let mut creating = HashSet::new();
        let holding = self.parts.holding(|first| self.delivery_current(first));
        let mut ready: Vec<_> = self
            .queued
            .iter()
            .enumerate()
            .filter_map(|(index, record)| {
                if record.part.is_some_and(|part| !self.parts.current(part))
                    || holding.holds(record)
                {
                    return None;
                }
                match record.delivery {
                    Delivery::BotCreate => {
                        creating.insert(record.update.entity);
                    }
                    Delivery::Health { .. } | Delivery::Tags { .. } | Delivery::Filter { .. }
                        if !self.identity_ready(record.update.entity) =>
                    {
                        return None;
                    }
                    Delivery::SpawnFlag { .. } if !self.created.contains(&self.owner) => {
                        return None;
                    }
                    Delivery::CreateBody(id) if Some(id) == body => created = true,
                    Delivery::Possession(_) if !created => return None,
                    Delivery::Possession(_) => bound = true,
                    Delivery::DestroyBody(_) | Delivery::Script { close: true, .. } if !bound => {
                        return None;
                    }
                    Delivery::BodyScript { id, last, delta }
                        if (delta
                            && !(if Some(id) == body {
                                bound
                            } else {
                                self.body_bound(id)
                            }))
                            || !self
                                .script_for(id)
                                .is_some_and(|script| script.stream.ready_to_send(last)) =>
                    {
                        return None;
                    }
                    Delivery::ProjectileConfirm { id, .. }
                        if !self.body_bound(id) || !self.created.contains(&id.entity) =>
                    {
                        // Even a fallback confirmation needs an acknowledged owner lease.
                        return None;
                    }
                    // A bot's first frame goes in its create's datagram, after
                    // it (`BotViews::ready`).
                    Delivery::BotFrames { last }
                        if !self.bot_views.ready(
                            record.update.entity,
                            last,
                            creating.contains(&record.update.entity),
                        ) =>
                    {
                        return None;
                    }
                    Delivery::Other(other) if !self.others.ready(other) => return None,
                    Delivery::Mode { last, .. } if !self.mode.current(last) => return None,
                    _ => {}
                }
                Some(Ready { index, record })
            })
            .collect();
        let own = ready.iter().position(|item| {
            matches!(item.record.delivery,
                Delivery::BodyScript { id, delta: true, .. } if self.bound == Some(id))
        });
        if let Some(own) = own {
            ready[..=own].rotate_right(1);
        }
        ready
    }

    /// Retain blocked records and remove only the exact records selected by the
    /// successful send, even when eligibility skipped an earlier queue entry.
    pub(crate) fn sent(&mut self, indexes: &[usize]) {
        if indexes.is_empty() {
            return;
        }
        for &index in indexes {
            match self.queued[index].delivery {
                Delivery::BodyScript { id, last, .. } => {
                    if let Some(script) = self.script_for_mut(id) {
                        script.sent(last);
                    }
                }
                Delivery::Other(other) => self.others.sent(other),
                Delivery::BotFrames { last } => {
                    let entity = self.queued[index].update.entity;
                    self.bot_views.sent(entity, last);
                }
                Delivery::Mode { last, .. } => self.mode.sent(last),
                Delivery::Placed { last } => {
                    let entity = self.queued[index].update.entity;
                    self.placed_views.sent(entity, last);
                }
                _ => {}
            }
        }
        let mut selected = indexes.iter().copied().peekable();
        let mut index = 0;
        self.queued.retain(|_| {
            let keep = selected.next_if_eq(&index).is_none();
            index += 1;
            keep
        });
    }

    /// The queue indexes of the records a datagram carried, in queue order
    /// (as [`WorldDelivery::sent`] takes them; [`WorldDelivery::ready`] may
    /// put one first).
    pub(crate) fn sent_indices(ready: &[Ready<'_>], sent: &[RecordSource]) -> Vec<usize> {
        let mut indexes: Vec<_> = sent
            .iter()
            .filter_map(|source| match *source {
                RecordSource::Queued(index) => Some(ready[index].index),
                RecordSource::Movement(_) => None,
            })
            .collect();
        indexes.sort_unstable();
        indexes
    }

    pub fn send_frame<E>(
        &mut self,
        tick: u32,
        mut movements: Vec<EntityUpdate>,
        reliable_only: bool,
        map_bits: Option<MapBits<'_>>,
        egress: &mut GameEgress<Arc<Record>>,
        send: impl FnOnce(Vec<u8>) -> Result<u32, E>,
    ) -> Result<SentFrame, SendError<E>> {
        if !reliable_only {
            self.prepare_body_updates(tick);
        }
        // A teleport's pose ([`Self::apply_body_moves`]) goes once its
        // body's create arrived, in a packet of its frame or later; a body
        // with correction history carries it in its own candidate.
        let teleport = if reliable_only {
            None
        } else {
            self.teleported
                .filter(|pose| pose.frame.is_none_or(|frame| frame <= tick))
                .zip(
                    self.body
                        .map(|body| body.id.entity)
                        .filter(|entity| self.created.contains(entity)),
                )
                .map(|(pose, entity)| EntityUpdate {
                    entity,
                    movement: Some(pose),
                    ..EntityUpdate::default()
                })
        };
        let script = self.body_script.as_ref();
        let history = script.and_then(|script| script.corrections.as_ref());
        let correction = if reliable_only {
            None
        } else {
            script.and_then(|script| {
                history?.candidate(tick, self.created.contains(&script.id.entity))
            })
        };
        let owner_index = correction
            .map(|correction| correction.update())
            .or(teleport)
            .map(|update| {
                let index = movements.len();
                movements.push(update);
                index
            });
        let queued = self.ready();
        let newest = self.command_ack(tick);
        let sent = egress.send_frame(
            FrameRecords {
                tick,
                clock: self.input.clock,
                map_bits: map_bits.filter(|_| self.world_started()),
                queued: &queued,
                movements: &movements,
                owner_correction: owner_index.is_some(),
                reliable_only,
            },
            |records| {
                let selected = owner_index
                    .filter(|&index| {
                        records
                            .iter()
                            .any(|record| std::ptr::eq(*record, &movements[index]))
                    })
                    .and(correction.as_ref());
                history.map_or(newest, |history| {
                    history.command_ack(tick, Some(newest), selected)
                })
            },
            |source| match source {
                RecordSource::Queued(index) => queued[index].tracked(),
                RecordSource::Movement(_) => unreachable!("movement records are not retried"),
            },
            send,
        )?;
        let indexes = Self::sent_indices(&queued, &sent.records);
        let traced = tracing::enabled!(target: "lucy::join", tracing::Level::DEBUG);
        for &index in &indexes {
            // The client takes this datagram's frame as the body's command
            // frame (`BodyStream::full_sent`), also for a body its player
            // has left since the frame was queued: D.Va's pilot, whose
            // graph takes the mech in her first ticks.
            if let Delivery::BodyScript {
                id, delta: false, ..
            } = self.queued[index].delivery
                && let Some(script) = self.script_for_mut(id)
            {
                script.stream.full_sent(tick);
            }
            let record = &self.queued[index];
            if let Some(kind) = traced.then(|| self.join_kind(record)).flatten() {
                tracing::debug!(
                    target: "lucy::join",
                    sequence = sent.sequence,
                    tick,
                    entity = format_args!("{:08X}", record.update.entity),
                    kind,
                    "record sent"
                );
            }
        }
        self.sent(&indexes);
        let carried =
            owner_index.is_some_and(|index| sent.records.contains(&RecordSource::Movement(index)));
        if tracing::enabled!(target: "lucy::movement", tracing::Level::DEBUG) {
            let pose = owner_index.and_then(|index| movements[index].movement);
            tracing::debug!(
                target: "lucy::movement",
                tick,
                sequence = sent.sequence,
                body = ?self.body.map(|body| body.id.entity),
                carried,
                frame = ?pose.and_then(|pose| pose.frame),
                position = ?pose.map(|pose| pose.position),
                flags = ?pose.map(|pose| pose.flags),
                "owner movement record"
            );
        }
        let history = self
            .body_script
            .as_mut()
            .and_then(|script| script.corrections.as_mut());
        match (correction, history) {
            (Some(correction), Some(history)) if carried => {
                history.sent(&correction);
            }
            (None, _) if carried => self.teleported = None,
            _ => {}
        }
        for source in &sent.records {
            let RecordSource::Movement(index) = *source else {
                continue;
            };
            let entity = movements[index].entity;
            if self.bots.contains(&entity) && !self.bot_sights.contains_key(&entity) {
                tracing::debug!(
                    target: "lucy::join",
                    entity = format_args!("{entity:08X}"),
                    sequence = sent.sequence,
                    tick,
                    "bot's first movement record sent"
                );
                self.bot_sights
                    .insert(entity, BotSight::Sent(sent.sequence));
            }
        }
        Ok(sent)
    }

    fn prepare_body_updates(&mut self, tick: u32) {
        self.for_retained(|world| world.prepare_body_updates(tick));
        // A split input gap can update physics history immediately. The owner
        // VM and health publish only after the queued command completes.
        if matches!(
            self.input.work.front(),
            Some(InputWork::Command {
                pending: Some(_),
                ..
            })
        ) {
            return;
        }
        let health = match (&mut self.body_script, &mut self.plain_vitals) {
            (Some(script), _) => script
                .runtime
                .take_health_update()
                .map(|health| (script.id.entity, health)),
            (None, Some(vitals)) if vitals.has_changed() => {
                vitals.clear_changed();
                self.body
                    .map(|body| (body.id.entity, vitals.cumulative_component()))
            }
            _ => None,
        };
        if let Some((entity, health)) = health {
            let mut components = vec![health];
            // The VM, owner and observers read the same current native word,
            // including revival on the same entity.
            if self.body.is_some_and(|body| body.id.entity == entity) {
                let bits = self.filter_word().expect("current body has a filter word");
                components.push(filter_component(bits));
            }
            self.body_health += 1;
            self.queue_health(EntityUpdate {
                entity,
                operation: Some(Operation::Update(components)),
                ..EntityUpdate::default()
            });
        }
        let tags = self.body_script.as_mut().and_then(|script| {
            let id = script.id;
            script
                .runtime
                .take_target_tags_update()
                .map(|tags| (id, tags))
        });
        if let Some((id, tags)) = tags {
            self.tag_revision += 1;
            self.queue_tags(id.entity, self.tag_revision, tags.clone());
            self.body_tags = Some((id, self.tag_revision, tags));
        }
        let kill_feed = self
            .body_script
            .as_ref()
            .and_then(|script| self.death.filter(|death| death.body == script.id))
            .map(|death| self.kill_feed_allowed(death, tick));
        let Some(script) = &mut self.body_script else {
            return;
        };
        let created = self.created.contains(&script.id.entity);
        let (record, replaced) = match script.next_record(created, kill_feed) {
            Ok(Some(record)) => record,
            Ok(None) => return,
            Err(error) => {
                self.drop_failed_script(&error.to_string());
                return;
            }
        };
        if let Some(replaced) = replaced {
            let id = script.id;
            self.queued.retain(|queued| {
                !matches!(queued.delivery, Delivery::BodyScript { id: queued_id, last, .. }
                    if queued_id == id && last == replaced)
            });
        }
        self.push(record);
    }

    /// A body whose script failed goes on without it until a pick of its
    /// hero replaces it. Say so once, with the first gap the VM reported, so
    /// a playtest shows why.
    fn drop_failed_script(&mut self, error: &str) {
        if let Some(script) = &self.body_script {
            let first = script
                .runtime
                .snapshot()
                .and_then(|snapshot| snapshot.diagnostics.first())
                .map(|item| {
                    format!(
                        "graph {:04X} node {:?}: {:?}",
                        item.site.graph, item.site.node, item.issue
                    )
                });
            eprintln!(
                "body {:08X} lost its script ({error}); first gap: {}",
                script.id.entity,
                first.as_deref().unwrap_or("none")
            );
        }
        self.cancel_body_script();
        self.script_failed = true;
    }

    /// The body's script stops (match.py `stop_body_script`), not failed.
    fn cancel_body_script(&mut self) {
        self.script_failed = false;
        if let Some(mut script) = self.body_script.take() {
            // Its persistent sends go with it.
            self.retired_sends
                .extend(script.runtime.take_message_ends());
            self.retired_sends.extend(script.runtime.held_sends());
            script.stream.retire();
            if let Some(mover) = &mut self.mover {
                let frame = mover.pose().frame.unwrap_or(script.frame);
                mover.track(frame, &MovementModifiers::default());
            }
            if let Some(projectiles) = &mut script.projectiles {
                self.queue_projectiles(script.id, projectiles.retire())
                    .expect("projectile retirement has no release payload");
                self.projectile_events.extend(
                    projectiles
                        .take_events()
                        .into_iter()
                        .map(|event| (script.id, event)),
                );
            }
            self.remove_stale();
        }
    }

    pub fn start(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
    ) -> io::Result<()> {
        let records = scene.initial_world(viewer)?;
        self.bots.extend(scene.bots().iter().map(|bot| bot.entity));
        // The bots' creates carry their target tags as they are now
        // ([`PreparedScene::initial_world`]).
        self.bot_tags.extend(scene.bots().iter().filter_map(|bot| {
            let (revision, _) = scene.bot_scripts().tags(bot.entity)?;
            Some((bot.entity, revision))
        }));
        for update in records {
            if self.bots.contains(&update.entity) {
                self.push(Record::new(update, Delivery::BotCreate));
            } else {
                self.push(Record::baseline(update));
            }
        }
        self.started = Some(tick);
        self.controller.reset_owner();
        self.controller.watch_from(self.watched_from_ms());
        // The player's controller graph runs from the world's start: hero
        // select, the multikills.
        self.controller_script = scene
            .controller()
            .start_script(
                scene.shared_graphs(),
                self.owner,
                viewer.team,
                self.ai.is_some(),
                scene.heroes(),
                tick,
            )
            .map_err(|error| {
                eprintln!(
                    "controller script of {:08X} can't start ({error})",
                    self.owner
                );
            })
            .ok();
        if self.placement.is_some()
            && let Some(script) = &mut self.controller_script
            && let Err(error) = script.set_entity_variable(DUMMY_BOT, ScriptValue::Bool(true))
        {
            eprintln!("dummy bot {:08X} not marked ({error})", self.owner);
        }
        // A custom game's hero pool of the player's team: `0C90` st65 takes
        // `080D` {`0458`: the heroes} into #10489, the list HeroSelect
        // allows (`m_8B103ADE`; the client refuses a hero outside it,
        // `sub_7FF789CB0C70`), as the Workshop's Set Player Allowed Heroes
        // and `0F2F` send it.
        let pool = scene.map().hero_pool(viewer.team);
        if !pool.is_empty() {
            let message = GameMessage {
                sender: GAME_MODE_ENTITY,
                target: self
                    .controller_script
                    .as_ref()
                    .map_or(0, ControllerScript::entity),
                message: ALLOWED_HEROES,
                parameters: Variables::from([(
                    ALLOWED_HEROES_LIST,
                    ScriptValue::Array(pool.iter().map(|&hero| ScriptValue::Asset(hero)).collect()),
                )]),
            };
            self.receive_controller_message(tick, &[], &message);
        }
        // Hero select opens on the mode's `0727`, which the room holds to
        // every entity (`crate::mode_script::held`): `0C90` st28 → `0738`
        // → `288B` st134 keeps it open while the player has no body.
        // The player's create sends the spawn room flag set.
        self.spawn_flag = (true, self.spawn_flag.1 + 1);
        Ok(())
    }

    /// The player's controller frame and the mode entity's first frame,
    /// `mode_frame`: the mode graph's now where it drives the mode entity
    /// (`crate::mode_script`), else [`PreparedScene::mode_ui`].
    pub fn present(
        &mut self,
        scene: &PreparedScene,
        mode_frame: ModeFrame<'_>,
        tick: u32,
    ) -> io::Result<()> {
        if self.controller.latest_data() == 0 && self.created.contains(&self.owner) {
            self.queue_controller(scene, tick, None)?;
        }
        // While heroes assemble the countdown frames are the mode entity's
        // first (combat.py `spawned`).
        if !self.mode.started() && !self.assembling {
            self.queue_mode_frame(mode_frame, tick)?;
        }
        self.presentation_due = self.controller.latest_data() == 0 || !self.mode.started();
        Ok(())
    }

    /// The hero of the player's body, `None` before his first pick.
    pub fn hero(&self) -> Option<u64> {
        self.body.map(|body| body.hero)
    }

    pub fn set_assembling(&mut self, assembling: bool) {
        self.assembling = assembling;
    }

    /// Whether the mode's own graph drives the match: its `0692` opens hero
    /// select while the heroes assemble and its end closes it (`288B`
    /// st32-st36), with no hand of the server's ([`Self::select_input`]).
    pub fn set_mode_graph(&mut self, mode_graph: bool) {
        self.mode_graph = mode_graph;
    }

    /// The messages the mode graph holds to every entity now
    /// (`ModeRunner::held`), before the world starts and each tick.
    pub fn set_mode_held(&mut self, held: &[GameMessage]) {
        self.mode_held.clear();
        self.mode_held
            .extend(held.iter().map(|message| message.message));
    }

    /// The match's overtime, for the current body's mode script and every
    /// later one (the mode entity's #3392e).
    pub fn set_overtime(&mut self, overtime: bool) {
        if self.overtime == overtime {
            return;
        }
        self.overtime = overtime;
        let failure = self
            .body_script
            .as_mut()
            .and_then(|script| script.runtime.set_mode_overtime(overtime).err());
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
    }

    /// The game mode entity's frame now, such as the countdown: whole when
    /// hand-built, else what changed since the frame the client
    /// acknowledged (`mode_view.rs`); false when the client has no mode
    /// entity yet (server.py `queue_mode_frame`).
    pub fn queue_mode_frame(&mut self, frame: ModeFrame<'_>, tick: u32) -> io::Result<bool> {
        let _replicate = lucy_core::phase::enter(lucy_core::phase::Phase::Replicate);
        if !self.created.contains(&GAME_MODE_ENTITY) {
            return Ok(false);
        }
        let watched_from_ms = self.watched_from_ms();
        if let Some(chunk) = self
            .mode
            .queue(frame, tick, watched_from_ms)
            .map_err(invalid)?
        {
            let last = chunk.last;
            self.push(Record::new(chunk.update, Delivery::Mode { last }));
            self.remove_stale();
        }
        Ok(true)
    }

    /// The countdown is over: a player with a hero gets hero select closed,
    /// and the skin selector goes (match.py `_end_assemble`). The close goes
    /// to `288B` as the client's would (stand-in for the mode graph's end of
    /// the assembly, which doesn't run).
    pub fn end_assemble(&mut self, scene: &PreparedScene, tick: u32) -> io::Result<()> {
        self.assembling = false;
        self.keep_open = false;
        if !self.can_handle_game_message() {
            return Ok(());
        }
        if self.body.is_some() {
            self.select_request(tick, SelectRequest::OpenOrClose(false));
        }
        self.queue_controller(scene, tick, None)
    }

    fn can_handle_game_message(&self) -> bool {
        self.started.is_some()
            && self.controller.latest_data() != 0
            && self.created.contains(&self.owner)
    }

    fn game_message(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        now: Duration,
        quanta: u32,
        message: &Message,
    ) -> io::Result<()> {
        if !self.can_handle_game_message() {
            return Ok(());
        }
        if message.id == crate::wheel::COMMUNICATION_ACTION {
            self.communication_action(message);
            return Ok(());
        }
        let Some(message) = ClientGameMessage::read(message) else {
            return Ok(());
        };
        if message.entity != self.owner {
            return Ok(());
        }
        if !matches!(message.guid, PICK_HERO | OPEN_OR_CLOSE) {
            self.instance_message(tick, message);
            return Ok(());
        }
        let request = message.hero_select(scene.heroes());
        tracing::debug!(
            target: "lucy::join",
            tick,
            guid = format_args!("{:016X}", message.guid),
            request = ?request.map(|request| match request {
                HeroSelectRequest::Pick(hero) => format!("pick {:016X}", hero.map_or(0, |hero| hero.guid)),
                HeroSelectRequest::ChangeHero => "change hero".to_owned(),
                HeroSelectRequest::OpenOrClose(wanted) => format!("open/close {wanted:?}"),
            }),
            "game message"
        );
        // The controller graph's `288B` decides (rid24: a pick he may make
        // now, of a hero he may play; rid22: an open where he may pick, any
        // close; st95/st98 close the screen); its frames go out when what
        // they show changes ([`Self::send_hero_select`]). The server keeps
        // the role queue, the body, the skin and the dead player's wait.
        match request {
            Some(HeroSelectRequest::Pick(Some(hero))) => {
                // The card's role queue (not a graph's: `STU_1AAB4B4F` still
                // answers every hero).
                if viewer
                    .card
                    .role
                    .is_some_and(|role| role != 0 && hero.role_number() != u8::try_from(role).ok())
                {
                    return Ok(());
                }
                let open = self
                    .controller_script
                    .as_ref()
                    .and_then(ControllerScript::hero_select_state)
                    .is_some_and(|state| state.open);
                let picked = self.select_request(tick, SelectRequest::Pick(hero.guid));
                if picked.and_then(|state| state.pick) != Some(hero.guid) {
                    return Ok(());
                }
                // The screen stays open until the heroes are assembled, as
                // in retail (match.py `game_message`); `288B` closes it.
                self.keep_open |= self.assembling && open;
                let skin = viewer
                    .card
                    .skins
                    .get(&hero.guid)
                    .copied()
                    .unwrap_or_default();
                // A dead player's pick waits for his respawn: the new hero
                // comes back at the spawn after the delay (assumption: as in
                // retail, where a hero change while dead keeps the timer).
                if self.death.is_some() {
                    self.respawn_hero = Some((hero.guid, skin));
                    return Ok(());
                }
                // match.py `game_message`: the same hero and skin keep the
                // body, unless its script failed (`needs_body`).
                let same = self
                    .body
                    .is_some_and(|body| (body.hero, body.skin) == (hero.guid, skin));
                if (self.script_failed || !same)
                    && let Some(entity) = self.next_body(now)
                {
                    self.switch(scene, viewer, tick, quanta, entity, (hero, skin), true)?;
                }
            }
            Some(HeroSelectRequest::OpenOrClose(wanted)) => {
                let shown = self.select_shown.is_some_and(|shown| shown.open);
                let open = wanted.unwrap_or(!shown);
                self.keep_open &= open;
                self.select_request(tick, SelectRequest::OpenOrClose(open));
            }
            // "Change Hero" as the heroes assemble: the null hero, which
            // `288B` rid24 takes as no pick (#2114e off), so the screen
            // lets him pick again. His body stays until the next pick.
            Some(HeroSelectRequest::ChangeHero) => {
                self.select_request(tick, SelectRequest::Pick(0));
            }
            Some(HeroSelectRequest::Pick(None)) | None => {}
        }
        Ok(())
    }

    /// A communication wheel choice (21608) runs on the current body as
    /// game message `02A3` ([`crate::wheel`]; match.py
    /// `communication_action` in leafall903/ORPHEUS); a failure stops the
    /// body's script, as any other body message does.
    fn communication_action(&mut self, message: &Message) {
        let Some((selection, parameters)) = crate::wheel::selection(message) else {
            return;
        };
        if !self.world_started() {
            return;
        }
        let Some(script) = &mut self.body_script else {
            return;
        };
        if let Err(error) = script.runtime.receive_message(0, selection, parameters) {
            self.drop_failed_script(&error.to_string());
        }
    }

    /// The ch3 ack: the last of the client's own command frames run (before
    /// the first, the frame before the first admitted, at most `tick`). The
    /// client keeps its commands from ack − 1 on
    /// (`lucy_physics::mover::correction` notes), so it resends those a
    /// dry tick waits for. Repeats past the wait run beyond his newest; the
    /// ack stays at his newest, so he still sends the frames they stood in
    /// for (`InputQueue::reconcile`). It is never past the frame an owner
    /// frame names.
    pub fn command_ack(&self, tick: u32) -> u32 {
        let processed = self.input.processed.unwrap_or_else(|| {
            self.input
                .first_admitted
                .map_or(tick, |frame| tick.min(frame.saturating_sub(1)))
        });
        match self.input.newest_real() {
            Some(newest)
                if frame_distance(processed, newest) != 0
                    && frame_distance(processed, newest) < FRAME_HALF =>
            {
                newest
            }
            _ => processed,
        }
    }

    pub fn queue_game_message(&mut self, tick: u32, received: Duration, message: Message) {
        if self.can_handle_game_message() {
            self.input.push(InputWork::Message {
                message,
                tick,
                received,
            });
        }
    }

    pub fn queue_skin(&mut self, hero: u64, tick: u32, received: Duration) {
        if self.can_handle_game_message() {
            self.input.push(InputWork::Skin {
                hero,
                tick,
                received,
            });
        }
    }

    fn apply_skin(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        hero: u64,
        tick: u32,
        now: Duration,
        quanta: u32,
    ) -> io::Result<()> {
        let Some(body) = self.body.filter(|body| body.hero == hero) else {
            return Ok(());
        };
        let Some(&skin) = viewer
            .card
            .skins
            .get(&hero)
            .filter(|&&skin| skin != body.skin)
        else {
            return Ok(());
        };
        if let Some(entity) = self.next_body(now) {
            let hero = scene.heroes().get(hero).expect("active hero");
            self.switch(scene, viewer, tick, quanta, entity, (hero, skin), true)?;
        }
        Ok(())
    }

    pub fn queue_commands(&mut self, tick: u32, commands: &[Command]) {
        if self.started.is_some() {
            self.input.commands(tick, commands);
        }
        // The datagram that said a bot's first record arrived ends here.
        let newest = self.input.newest_real();
        for sight in self.bot_sights.values_mut() {
            if *sight == BotSight::Arrived {
                *sight = BotSight::Shown(newest);
            }
        }
    }

    /// Tests of what a command does, not of when: input runs as it comes,
    /// as an AI player's does.
    #[cfg(test)]
    pub(crate) fn unbuffered(mut self) -> Self {
        self.input.immediate = true;
        self
    }

    /// The input of `ticks` server ticks goes to work ([`InputQueue::release`]):
    /// one command a tick; none when none came (the body waits for it),
    /// past [`MAX_WAIT`] dry ticks a repeat of the last input, past
    /// [`MAX_REPEATS`] repeats a neutral frame.
    pub fn release_input(&mut self, ticks: u32) {
        let body = self.mover.is_some();
        self.input.release(ticks, body);
    }

    pub fn has_input_work(&self) -> bool {
        !self.input.work.is_empty() && !self.output_birth_pending()
    }

    /// A volley's actor output is still unpublished: the command drain
    /// holds until [`Self::release_projectile_outputs`].
    fn output_birth_pending(&self) -> bool {
        self.body_script
            .as_ref()
            .is_some_and(|script| script.output_birth)
    }

    /// The room published this tick's actor births
    /// ([`crate::combat::deliver_projectiles`]); later commands may run.
    pub(crate) fn release_projectile_outputs(&mut self) {
        for script in self.scripts_mut() {
            script.output_birth = false;
        }
    }

    /// The shared entity snapshot this tick's scripts see.
    pub(crate) fn map_variables(&self) -> &Arc<[(u32, Variables)]> {
        &self.map_variables
    }

    pub fn combat_body_active(&self) -> bool {
        self.body_script.is_some()
    }

    /// The hero of the player's current body.
    pub fn current_hero(&self) -> Option<u64> {
        self.body.map(|body| body.hero)
    }

    /// The hits and melees of the input processed since the last call.
    pub fn take_shots(&mut self) -> Vec<PosedShot> {
        std::mem::take(&mut self.shots)
    }

    /// Split read-only client visibility from the mutable body VM while
    /// resolving a shot. No predicate or target snapshot is copied.
    pub fn with_weapon_query<R>(
        &mut self,
        frame: u32,
        query: impl FnOnce(
            &dyn Fn(u32) -> bool,
            &mut dyn FnMut(
                &lucy_script::vm::ShotEvent,
                lucy_script::weapons::HitFilterPath,
                u32,
            ) -> bool,
        ) -> R,
    ) -> R {
        let started = self.started.is_some();
        let created = &self.created;
        let sights = &self.bot_sights;
        let script = &mut self.body_script;
        let visible = |entity| {
            started
                && created.contains(&entity)
                && matches!(
                    sights.get(&entity),
                    Some(&BotSight::Shown(from))
                        if from.is_none_or(|from| (frame.wrapping_sub(from) as i32) > 0)
                )
        };
        let mut filter = |shot: &lucy_script::vm::ShotEvent, path, candidate| {
            script
                .as_mut()
                .is_some_and(|script| script.runtime.passes_weapon_filter(shot, path, candidate))
        };
        query(&visible, &mut filter)
    }

    /// The player's current body.
    pub fn current_body(&self) -> Option<u32> {
        self.body.map(|body| body.id.entity)
    }

    /// The view turn of a body placed at a spawn point (first spawn,
    /// respawn, new round), once the client has its possession: the client
    /// keeps its view on the player, not the body, and only 25006/25008/
    /// 25009 set it (`refs/reports/RespawnFacing.md`), so without it a
    /// respawn kept the view of the death. Taken once; a newer body drops
    /// it.
    pub fn take_spawn_view(&mut self) -> Option<CombatNotice> {
        let (id, yaw) = self.spawn_view?;
        if self.body.is_none_or(|body| body.id != id) {
            self.spawn_view = None;
            return None;
        }
        if self.bound != Some(id) {
            return None;
        }
        self.spawn_view = None;
        Some(CombatNotice::View { yaw })
    }

    /// The bodies the target searches can find from now on
    /// (`Combat::target_candidates`): the current body's and the next.
    pub fn set_target_candidates(&mut self, candidates: &[TargetCandidate]) {
        self.target_candidates.clear();
        self.target_candidates.extend_from_slice(candidates);
        if let Some(script) = &mut self.body_script {
            script.runtime.set_target_candidates(candidates);
        }
        for slot in self.retained.values_mut() {
            if let Some(script) = &mut slot.script {
                script.runtime.set_target_candidates(candidates);
            }
        }
    }

    /// What stands in the match beside the map and the bodies this tick.
    pub fn set_surroundings(&mut self, surroundings: &Arc<Surroundings>) {
        if let Some(script) = &mut self.body_script {
            script.runtime.set_surroundings(surroundings);
        }
    }

    /// The pickups the map's placeables hold now (the health packs), for
    /// the body's search.
    pub fn set_pickups(&mut self, pickups: &[Pickup]) {
        self.pickups.clear();
        self.pickups.extend_from_slice(pickups);
        if let Some(script) = &mut self.body_script {
            script.runtime.set_pickups(pickups);
        }
        for slot in self.retained.values_mut() {
            if let Some(script) = &mut slot.script {
                script.runtime.set_pickups(pickups);
            }
        }
    }

    /// Other scripts' effective entity variables, shared for this tick.
    pub fn set_map_variables(&mut self, variables: &Arc<[(u32, Variables)]>) {
        self.map_variables = Arc::clone(variables);
        if let Some(script) = &mut self.controller_script
            && let Err(error) = script.set_map_variables(variables)
        {
            eprintln!("controller script of {:08X} stopped ({error})", self.owner);
            self.controller_script = None;
        }
        if let Some(script) = &mut self.body_script
            && let Err(error) = script.runtime.set_map_variables(variables)
        {
            self.drop_failed_script(&error.to_string());
        }
        self.for_retained(|world| {
            if let Some(script) = &mut world.body_script
                && let Err(error) = script.runtime.set_map_variables(variables)
            {
                world.drop_failed_script(&error.to_string());
            }
        });
    }

    /// The entities every graph of the match holds Invincible this tick
    /// (`STU_D07EBF01`, `lucy_script::vm::BodyEffects::invincible`): another
    /// body's graph may hold this player's body (Zarya's Projected Barrier,
    /// `025C` rid37).
    pub fn set_invincible(&mut self, invincible: &Arc<[u32]>) {
        self.invincible = Arc::clone(invincible);
    }

    /// The entities his bodies' graphs hold Invincible, their own or
    /// another's ([`Self::set_invincible`] tells the match's worlds).
    pub fn invincible_targets(&self) -> impl Iterator<Item = u32> + '_ {
        self.scripts()
            .filter_map(|script| script.runtime.effects())
            .flat_map(BodyEffects::invincible_targets)
    }

    /// The controller and body variables other entities' graphs can read.
    pub fn entity_variables(&self) -> Vec<(u32, Variables)> {
        self.controller_script
            .as_ref()
            .and_then(|script| script.snapshot())
            .into_iter()
            .chain(
                self.body_script
                    .as_ref()
                    .and_then(|script| script.runtime.snapshot()),
            )
            .chain(
                self.retained
                    .values()
                    .filter_map(|slot| slot.script.as_ref()?.runtime.snapshot()),
            )
            .map(|snapshot| (snapshot.entity, snapshot.entity_variables()))
            .collect()
    }

    /// Tests: the player's controller's instances of scope `scope`
    /// (`vm/scopes.rs`), in order: the first is the one a client's 21616
    /// from it names (the Training Partner console's scope 126, where its
    /// picker sends `1213`).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn controller_scope_instances(&self, scope: u32) -> Vec<u16> {
        let Some(snapshot) = self
            .controller_script
            .as_ref()
            .and_then(|script| script.snapshot())
        else {
            return Vec::new();
        };
        snapshot
            .instances
            .iter()
            .filter(|(_, instance)| instance.scope.as_ref().is_some_and(|link| link.id == scope))
            .map(|(&id, _)| id)
            .collect()
    }

    /// Tests: whether the last controller frame queued runs state `state`
    /// of the controller's instance of graph `graph` (its own or a scope
    /// instance on it).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn controller_frame_state(&self, graph: u32, state: u16) -> bool {
        let (Some(sent), Some(snapshot)) = (
            &self.controller_sent,
            self.controller_script
                .as_ref()
                .and_then(ControllerScript::snapshot),
        ) else {
            return false;
        };
        snapshot.instances.iter().any(|(&id, instance)| {
            instance.graph == graph && sent.state(id, state).is_some_and(|state| state.is_active())
        })
    }

    /// Tests: whether state `state` of the current body's instance of graph
    /// `graph` is active.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn body_state_active(&self, graph: u32, state: u16) -> bool {
        self.body_script
            .as_ref()
            .and_then(|script| script.runtime.snapshot())
            .is_some_and(|snapshot| {
                snapshot.instances.values().any(|instance| {
                    instance.graph == graph
                        && instance
                            .states
                            .get(&state)
                            .is_some_and(|state| state.active)
                })
            })
    }

    /// Tests: the targets of the active scope state `state` of the current
    /// body's instance of graph `graph`, each with the instance its frame
    /// record names there (`lucy_script` `vm/scopes.rs`).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn body_scope_hits(&self, graph: u32, state: u16) -> Vec<(u32, Option<u16>)> {
        let Some(snapshot) = self
            .body_script
            .as_ref()
            .and_then(|script| script.runtime.snapshot())
        else {
            return Vec::new();
        };
        snapshot
            .instances
            .values()
            .filter(|instance| instance.graph == graph)
            .filter_map(|instance| instance.states.get(&state))
            .filter(|state| state.active)
            .flat_map(|state| state.scopes.iter().map(|hit| (hit.target, hit.instance)))
            .collect()
    }

    /// Tests: whether the client acknowledged an owner frame of the current
    /// body in which state `state` of its instance of graph `graph` runs
    /// (the owner stream's base), and the entity variable `variable` as
    /// that frame left it.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn body_delivered(&self, graph: u32, state: u16, variable: u32) -> (bool, ScriptValue) {
        let Some((script, (_, base))) = self
            .body_script
            .as_ref()
            .and_then(|script| Some((script, script.stream.base()?)))
        else {
            return (false, ScriptValue::Null);
        };
        let running = script.runtime.snapshot().is_some_and(|snapshot| {
            snapshot.instances.iter().any(|(&id, instance)| {
                instance.graph == graph
                    && base.state(id, state).is_some_and(|state| state.is_active())
            })
        });
        let value = base
            .entity_variable(variable)
            .cloned()
            .unwrap_or(ScriptValue::Null);
        (running, value)
    }

    /// The client's hero settings (21604, the whole list): kept for every
    /// body the player plays from now on, and given to the current one at
    /// once, whose graphs react to them (`01CF` st115/st116 watch ALLIED
    /// HEALTH BARS); a setting the list leaves out goes back to DEFAULT.
    pub fn update_hero_settings(&mut self, entries: &[HeroSetting]) {
        self.hero_settings.replace(entries);
        let Some(body) = self.body else {
            return;
        };
        let variables: Variables = hero_setting_variables(&self.hero_settings, body.hero).collect();
        let failure = self
            .body_script
            .as_mut()
            .filter(|script| script.id == body.id)
            .and_then(|script| script.runtime.set_entity_variables(&variables).err());
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
    }

    /// Whether the player's current body is dead (combat.py `is_dead`).
    pub fn body_dead(&self) -> bool {
        self.death.is_some()
    }

    /// Where the player's body stands while it is alive in the world (the
    /// match flow's objectives count it).
    pub fn body_position(&self) -> Option<[f64; 3]> {
        self.started?;
        self.body?;
        if self.death.is_some() {
            return None;
        }
        Some(self.mover.as_ref()?.pose().position)
    }

    /// The centre of the player's body's capsule while it is alive in the
    /// world (its mover data and stance), and how far it is above the feet:
    /// what the environment's death rules test (`map_areas` module notes).
    pub fn body_centre(&self) -> Option<([f64; 3], f64)> {
        let feet = self.body_position()?;
        let capsule = self.body_capsule()?;
        let [x, y, z] = capsule.position.map(f64::from);
        let centre = y + f64::from(capsule.top + capsule.radius) / 2.0;
        Some(([x, centre, z], centre - feet[1]))
    }

    /// The capsule of the player's body while it is alive in the world, as
    /// it blocks other bodies' moves ([`blocks`]).
    pub fn body_capsule(&self) -> Option<CapsulePose> {
        self.body_position()?;
        Some(self.mover.as_ref()?.capsule())
    }

    /// Whether the player's body is in both team categories since its last
    /// move ([`lucy_physics::mover::Mover::blocks_both_teams`], [`blocks`]).
    pub fn blocks_both_teams(&self) -> bool {
        self.mover.as_ref().is_some_and(Mover::blocks_both_teams)
    }

    /// The living bodies that block this player's body ([`blocks`]) where
    /// they are now, for the commands it runs next: a bot only for the
    /// commands his client made with it drawn ([`Blocker`]).
    pub fn set_blockers(&mut self, blockers: Vec<Blocker>) {
        let mut capsules = std::mem::take(&mut self.blockers);
        let mut from = std::mem::take(&mut self.blockers_from);
        capsules.clear();
        from.clear();
        let mut drawn: Vec<_> = blockers
            .into_iter()
            .filter_map(|blocker| {
                let after = blocker.bot.map_or(Some(None), |bot| self.bot_drawn(bot))?;
                Some((after, blocker.capsule))
            })
            .collect();
        // Those for every command first, then by the frame they start
        // after: each command meets a prefix ([`Self::advance_command`]).
        drawn.sort_by_key(|&(after, _)| after);
        for (after, capsule) in drawn {
            from.push(after);
            capsules.push(capsule);
        }
        self.blockers = capsules;
        self.blockers_from = from;
    }

    /// The current body's native kind/routing/category word, with its
    /// authoritative current life and invulnerability bits.
    pub fn filter_word(&self) -> Option<u64> {
        possession::BodyParts::current(self).filter_word()
    }

    /// The player's body as a target this tick (combat.py `_targets`: a
    /// player in the world with a body), hurt when its pools are below
    /// their maximum.
    pub fn combat_target(&self, scene: &PreparedScene, team: u8) -> Option<PlayerTarget> {
        self.started?;
        possession::BodyParts::current(self).combat_target(
            scene,
            self.owner,
            team,
            self.possession_bodies(),
            |hero| self.ai_control(scene.graphs(), hero),
        )
    }

    /// Whether this client can name `entity` in a combat notice or a kill
    /// feed line (server.py `combat_identity_ready`): his own current body,
    /// another player's body once its possession arrived, a bot once its
    /// create arrived.
    pub fn combat_identity_ready(&self, entity: u32) -> bool {
        if !self.world_started() {
            return false;
        }
        if self.owns_body(entity) {
            return self.current_body() == Some(entity) || self.created.contains(&entity);
        }
        self.others
            .possession_confirmed(entity)
            .unwrap_or_else(|| self.created.contains(&entity))
    }

    fn readiness(&self) -> ViewerReadiness<'_> {
        ViewerReadiness {
            mode_ready: self.mode_ready(),
            own_body: self.current_body(),
            created: Some(&self.created),
            watched_from_ms: self.watched_from_ms(),
        }
    }

    /// combat.py `kill_feed_allowed` for the own body: the mode UI arrived,
    /// the death is fresh and the client can name the body and its killer.
    fn kill_feed_allowed(&self, death: BodyDeath, tick: u32) -> bool {
        self.mode_ready()
            && kill_feed_fresh(tick, death.tick)
            && self.combat_identity_ready(death.body.entity)
            && self.combat_identity_ready(death.killer)
    }

    /// combat.py `_damage` and `_died` for the player's current body, its
    /// messages included ([`Self::apply_damage`], then
    /// [`Self::send_hit_messages`] without assists).
    pub fn damage_body(
        &mut self,
        scene: &PreparedScene,
        hit: &PlayerHit,
        tick: u32,
        now: Duration,
    ) -> Option<BodyDamage> {
        let damage = self.apply_damage(scene, hit, tick, now)?;
        self.send_hit_messages(hit, &damage, &[]);
        Some(damage)
    }

    /// combat.py `_damage` and `_died` for the player's current body: its
    /// pools take the hit, scaled by the damage-taken modifiers his graphs
    /// hold (`vm/statuses.rs`: Nano Boost's reduction; Deflect's ×0 for an
    /// attacker in front, its party filter tested on the hit's shooter),
    /// shields, armour, health, and its script's health follows; a killing
    /// hit makes it dead and sets its respawn after the mode's time. The
    /// hit's source is kept as the body's attacker
    /// ([`Self::recent_attackers`]). Its messages are
    /// [`Self::send_hit_messages`]'s.
    pub fn apply_damage(
        &mut self,
        scene: &PreparedScene,
        hit: &PlayerHit,
        tick: u32,
        now: Duration,
    ) -> Option<BodyDamage> {
        if self.current_body() != Some(hit.body) {
            return self
                .on_retained(hit.body, |world| world.apply_damage(scene, hit, tick, now))
                .flatten();
        }
        let body = self.body.filter(|body| body.id.entity == hit.body)?;
        if self.death.is_some() || hit.amount.is_nan() || hit.amount <= 0.0 {
            return None;
        }
        if !self.can_be_damaged() {
            return None;
        }
        let mut tags = hit.tags;
        // An Invincible state (`STU_D07EBF01`, his own or another's graph)
        // keeps his pools whole: the hit is a contact only, which his
        // graphs take as `00C8.025` (Zarya's barrier aura `025D` forwards
        // it to her barrier). Its modifiers changed nothing, so they credit
        // no one. A kill passes it ([`PlayerHit::kill`]).
        let invincible = !hit.kill
            && (self.invincible.contains(&body.id.entity)
                || self
                    .body_effects()
                    .is_some_and(|effects| effects.invincible(body.id.entity)));
        if invincible {
            let amount = match self
                .body_script
                .as_mut()
                .filter(|script| script.id == body.id)
            {
                Some(script) => script
                    .runtime
                    .combat_scale(DAMAGE_TAKEN, &mut tags, hit.shooter.source)
                    .apply(hit.amount),
                None => hit.amount,
            };
            tracing::debug!(
                target: "lucy::hits",
                "invincible {:08X} took a contact of {amount:.3} from {:08X}",
                body.id.entity,
                hit.shooter.source
            );
            self.send_contact(hit, tags, amount);
            return None;
        }
        let amount = self.taken_scale(DAMAGE_TAKEN, &mut tags, hit.shooter.source, hit.amount);
        let death_tick = hit.world_tick.unwrap_or(tick);
        let source = Death {
            time: now.as_secs_f64(),
            frame: death_tick,
            killer: hit.shooter.source,
        };
        // Workshop Unkillable (`STU_61FE0F01`) holds the body at its floor.
        let unkillable = self.body_effects().and_then(BodyEffects::unkillable);
        let mut failure = None;
        let result = match self
            .body_script
            .as_mut()
            .filter(|script| script.id == body.id)
        {
            Some(script) => {
                let vitals = script.runtime.vitals_mut()?;
                let result = vitals.damage_with_floor(amount, source, unkillable, tags.pools());
                tracing::debug!(
                    target: "lucy::hits",
                    "{:08X} took {:.3} of {:.3} from {:08X}, {:.1} left",
                    body.id.entity,
                    result.dealt,
                    hit.amount,
                    hit.shooter.source,
                    vitals.total()
                );
                if result.dealt > 0.0 {
                    failure = script.runtime.health_changed().err();
                }
                result
            }
            None => self
                .plain_vitals
                .get_or_insert_with(|| hero_vitals(scene, body.hero))
                .damage_with_floor(amount, source, unkillable, tags.pools()),
        };
        if result.dealt <= 0.0 {
            self.send_contact(hit, tags, amount);
            return None;
        }
        self.body_health += 1;
        let attacker = hit.shooter.owner.unwrap_or(hit.shooter.source);
        self.attackers.retain(|attack| {
            attack.body == body.id.entity
                && attack.source != attacker
                && credits_damage(attack.at, now)
        });
        self.attackers.push(Attack {
            body: body.id.entity,
            source: attacker,
            at: now,
        });
        if result.killed {
            self.death = Some(BodyDeath {
                body: body.id,
                killer: hit.shooter.source,
                tick: death_tick,
                died_at: now,
                due: None,
                revive_at: None,
            });
        }
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
        Some(BodyDamage {
            taken: amount,
            dealt: result.dealt,
            killed: result.killed,
            tags,
            drained: result.drained,
        })
    }

    /// The messages of a hit [`Self::apply_damage`] applied to the current
    /// body: the hurt notice (25000, [`CombatNotice::Hurt`]) for his
    /// client's damage direction arc when another dealt it from a known
    /// place ([`PlayerHit::from`]), then the body's script's: the damage
    /// message (`0011.025`), and for a killing hit the "died" message
    /// (003E.025, which pulses the kill feed line), both naming `assists`
    /// (`03E7`: the assisters' bodies, [`crate::combat::kill_credit`]).
    pub fn send_hit_messages(&mut self, hit: &PlayerHit, damage: &BodyDamage, assists: &[u32]) {
        if self.current_body() != Some(hit.body) {
            self.on_retained(hit.body, |world| {
                world.send_hit_messages(hit, damage, assists)
            });
            return;
        }
        if let Some(from) = hit.from.filter(|_| !self.headless) {
            self.hurt.push(CombatNotice::Hurt {
                victim: hit.body,
                attacker: hit.shooter.source,
                from: from.map(|axis| axis as f32),
                dealt: damage.dealt,
            });
        }
        let Some(script) = self
            .body_script
            .as_mut()
            .filter(|script| script.id.entity == hit.body)
        else {
            return;
        };
        let camera = damage
            .killed
            .then(|| script.runtime.death_camera(hit.shooter.source))
            .flatten();
        let messages = hit_messages(
            hit,
            damage.tags,
            (damage.taken, damage.dealt),
            damage.killed.then_some(assists),
            camera,
        );
        let failure = messages.into_iter().find_map(|(message, parameters)| {
            script.runtime.receive_message(0, message, parameters).err()
        });
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
    }

    /// A damaging hit that dealt the body nothing (an Invincible state
    /// held it, or its modifiers or floor left nothing): its script still
    /// takes the contact message (`00C8.025`,
    /// [`crate::combat::contact_message`]) with what the hit brought.
    fn send_contact(&mut self, hit: &PlayerHit, tags: DamageTags, amount: f64) {
        let Some(script) = self
            .body_script
            .as_mut()
            .filter(|script| script.id.entity == hit.body)
        else {
            return;
        };
        let (message, parameters) =
            crate::combat::contact_message(hit.shooter.source, amount, tags, hit.direction);
        if let Err(error) = script.runtime.receive_message(0, message, parameters) {
            self.drop_failed_script(&error.to_string());
        }
    }

    /// The hurt notices of the hits since the last call, in order.
    pub fn take_hurt_notices(&mut self) -> Vec<CombatNotice> {
        std::mem::take(&mut self.hurt)
    }

    /// The players' sources (bodies) of the damage the body `body` took
    /// within [`crate::combat::DAMAGE_CREDIT`] before `now`, each once, in the order of
    /// their last hits.
    pub fn recent_attackers(&self, body: u32, now: Duration) -> Vec<u32> {
        self.attackers
            .iter()
            .filter(|attack| attack.body == body && credits_damage(attack.at, now))
            .map(|attack| attack.source)
            .collect()
    }

    /// The assist credits the current body's states hold now
    /// ([`OwnerBodyRuntime::assists`]).
    pub fn assist_links(&self) -> Vec<AssistLink> {
        let Some(body) = self.body else {
            return Vec::new();
        };
        self.body_script
            .as_ref()
            .filter(|script| script.id == body.id)
            .map(|script| script.runtime.assists())
            .unwrap_or_default()
    }

    /// combat.py `heal_area` for the player's living body, the heal `hit`
    /// scaled by the healing modifiers his graphs hold for a heal with its
    /// tags (Biotic Grenade's anti-heal and heal boost, `vm/statuses.rs`;
    /// party filters tested on the healer). Returns what the pools took.
    pub fn heal_body(&mut self, scene: &PreparedScene, hit: &PlayerHit) -> f64 {
        if self.current_body() != Some(hit.body) {
            return self
                .on_retained(hit.body, |world| world.heal_body(scene, hit))
                .unwrap_or(0.0);
        }
        let Some(current) = self.body.filter(|current| current.id.entity == hit.body) else {
            return 0.0;
        };
        if self.death.is_some() {
            return 0.0;
        }
        let mut tags = hit.tags;
        let amount = self.taken_scale(HEALING_TAKEN, &mut tags, hit.shooter.source, hit.amount);
        let mut failure = None;
        let given = match self
            .body_script
            .as_mut()
            .filter(|script| script.id == current.id)
        {
            Some(script) => {
                let Some(vitals) = script.runtime.vitals_mut() else {
                    return 0.0;
                };
                let given = vitals.heal_pools(amount, hit.pools);
                if given > 0.0 {
                    failure = script.runtime.health_changed().err();
                }
                given
            }
            None => self
                .plain_vitals
                .get_or_insert_with(|| hero_vitals(scene, current.hero))
                .heal_pools(amount, hit.pools),
        };
        if given > 0.0 {
            self.body_health += 1;
        }
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
        given
    }

    /// Whether the player may change heroes now: while dead (assumption:
    /// the dead change heroes as in retail, the new hero taking the
    /// respawn), before his first body, or while his body is not known to
    /// stand outside his team's spawn rooms (game-rules.md 23).
    pub fn may_change_hero(&self) -> bool {
        self.death.is_some() || self.body.is_none() || self.spawn_room != Some(false)
    }

    /// Whether his living body stood in one of his team's spawn rooms when
    /// last measured; `None` when dead, gone or the team has no room.
    pub fn in_spawn_room(&self) -> Option<bool> {
        self.spawn_room
    }

    /// The spawn rooms each tick (`map_areas` module notes): whether the
    /// living body stands in one of his team's; the client's spawn room
    /// flag (component 74 field 6) follows [`Self::may_change_hero`]. The
    /// room's heal and invulnerability are the mode body graph's (`0C8E`
    /// st11 and st13, on the room's `0723`: `crate::placed_script`).
    pub fn area_step(&mut self, scene: &PreparedScene, viewer: &PlayerAppearance<'_>) {
        if self.started.is_none() {
            return;
        }
        self.spawn_room = match (self.body, &self.mover, self.death) {
            (Some(_), Some(mover), None) => {
                scene.in_spawn_room(viewer.team, viewer.room, mover.pose().position)
            }
            _ => None,
        };
        self.shield_step();
        let inside = self.may_change_hero();
        // The controller graph's `STU_E4C6AAB4` reads the same field 6.
        if let Some(script) = &mut self.controller_script {
            script.set_may_pick(inside);
        }
        if inside != self.spawn_flag.0 {
            let revision = self.spawn_flag.1 + 1;
            self.spawn_flag = (inside, revision);
            self.push(Record::new(
                crate::scene::spawn_room_flag(self.owner, inside),
                Delivery::SpawnFlag { revision },
            ));
            self.remove_stale();
        }
    }

    /// The body's filter word follows the statuses its graphs hold
    /// ([`crate::scene::SHIELDED`], `scene` module notes): the owner's client then
    /// predicts no explosion push on it, as it gets none from the server
    /// ([`Self::can_be_damaged`]). A dead body's word comes with its pools.
    fn shield_step(&mut self) {
        let Some(body) = self.body.filter(|_| self.death.is_none()) else {
            return;
        };
        let shielded = self.body_effects().is_some_and(BodyEffects::invulnerable);
        if shielded == self.shield.0 {
            return;
        }
        let revision = self.shield.1 + 1;
        self.shield = (shielded, revision);
        let bits = self.filter_word().expect("current body has a filter word");
        self.push(Record::new(
            EntityUpdate {
                entity: body.id.entity,
                operation: Some(Operation::Update(vec![filter_component(bits)])),
                ..EntityUpdate::default()
            },
            Delivery::Filter { revision },
        ));
        self.remove_stale();
    }

    /// The statuses and combat modifiers the current body's states hold.
    fn body_effects(&self) -> Option<&BodyEffects> {
        let body = self.body?;
        self.body_script
            .as_ref()
            .filter(|script| script.id == body.id)
            .and_then(|script| script.runtime.effects())
    }

    /// A health change of `amount` of `kind` with `tags` on the current
    /// body, with `other` its attacker or healer, as its graphs' modifiers
    /// make it (`OwnerBodyRuntime::combat_scale`); their notices go out
    /// with the body's messages ([`Self::take_messages`]).
    fn taken_scale(&mut self, kind: u64, tags: &mut DamageTags, other: u32, amount: f64) -> f64 {
        let body = self.body;
        let scaled = match self
            .body_script
            .as_mut()
            .filter(|script| body.is_some_and(|body| script.id == body.id))
        {
            Some(script) => script.runtime.combat_scale(kind, tags, other),
            None => Scaled::NONE,
        };
        self.modified.extend(scaled.notices(amount, other));
        scaled.apply(amount)
    }

    /// Whether a hit can hurt the current body: no invulnerable status
    /// (`STU_9028E035`) held by his graphs (the spawn room's is `0C8E`
    /// st11). An explosion pushes only a body it can hurt (the user's game
    /// check, 2026-11-17: no push in the spawn room), so the knockback takes
    /// the same gate as the damage.
    fn can_be_damaged(&self) -> bool {
        !self.body_effects().is_some_and(BodyEffects::invulnerable)
    }

    /// An uncapped graph or explosion push on the current living body,
    /// delivered for its next posed frame. Owner corrections carry pushes
    /// the victim's own client does not predict. Direct ModifyHealth force
    /// uses [`Self::knock_force`] for its cap and victim mover scale.
    /// Both paths refuse protected or killed bodies and credit only an
    /// accepted push to `by` ([`Self::knocked_by`]).
    pub fn knock(&mut self, body: u32, push: [f64; 3], by: Shooter, now: Duration) -> bool {
        if let Some(knocked) = self.on_retained(body, |world| world.knock(body, push, by, now)) {
            return knocked;
        }
        if self.current_body() != Some(body) || self.death.is_some() || !self.can_be_damaged() {
            return false;
        }
        let Some(mover) = &mut self.mover else {
            return false;
        };
        mover.push(push);
        self.record_external_push(body, by, now);
        true
    }

    /// A direct ModifyHealth force: the same body/protection gates as
    /// explosion knockback, followed by its native cap and victim mover scale.
    pub fn knock_force(
        &mut self,
        body: u32,
        push: [f64; 3],
        speed_cap: f64,
        by: Shooter,
        now: Duration,
    ) -> bool {
        if let Some(knocked) = self.on_retained(body, |world| {
            world.knock_force(body, push, speed_cap, by, now)
        }) {
            return knocked;
        }
        if self.current_body() != Some(body) || self.death.is_some() || !self.can_be_damaged() {
            return false;
        }
        let Some(mover) = &mut self.mover else {
            return false;
        };
        if !crate::combat::queue_hit_force(mover, push, speed_cap) {
            return false;
        }
        self.record_external_push(body, by, now);
        true
    }

    fn record_external_push(&mut self, body: u32, by: Shooter, now: Duration) {
        self.knocks.knocked(body, by, now);
        let frame = self.mover.as_ref().and_then(|mover| mover.pose().frame);
        if let Some(script) = self
            .body_script
            .as_mut()
            .filter(|script| script.id.entity == body)
        {
            let next = frame.unwrap_or(script.frame).saturating_add(1);
            script.external_motion(next);
        }
    }

    /// Who last knocked the player's body `body` so that its environment
    /// kill at `now` is theirs ([`KnockCredit`]).
    pub fn knocked_by(&self, body: u32, now: Duration) -> Option<Shooter> {
        self.knocks.credit(body, now)
    }

    /// The tick's environment kills are dealt ([`KnockCredit::settle`]).
    pub fn settle_knock(&mut self) {
        self.knocks.settle();
    }

    /// Who the player's body's graphs named its environment kill credits
    /// since the last call (`STU_545AB3B8`), for the match to resolve
    /// ([`crate::combat::Combat::apply_environment_credits`]).
    pub fn take_environment_credits(&mut self) -> Vec<EnvironmentCredit> {
        self.body_outputs(|runtime| runtime.take_environment_credits())
    }

    /// A graph named who an environment kill of the player's living body
    /// `body` credits at `now` ([`KnockCredit::named`]).
    pub fn credit_environment(&mut self, body: u32, by: Option<Shooter>, now: Duration) {
        if self
            .on_retained(body, |world| world.credit_environment(body, by, now))
            .is_some()
        {
            return;
        }
        if self.current_body() == Some(body) && self.death.is_none() {
            self.knocks.named(body, by, now);
        }
    }

    /// An aura comes on the player's living body (Biotic Grenade's
    /// explosion, an ApplyAura) or goes off it.
    pub fn change_aura(&mut self, change: &AuraChange) {
        if self
            .on_retained(change.host(), |world| world.change_aura(change))
            .is_some()
        {
            return;
        }
        if self.death.is_some() && matches!(change, AuraChange::Apply { .. }) {
            return;
        }
        let Some(body) = self.body else {
            return;
        };
        let failure = self
            .body_script
            .as_mut()
            .filter(|script| script.id == body.id)
            .and_then(|script| script.runtime.change_aura(change).err());
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
    }

    /// A scope instance a scope state elsewhere (the Training Partner
    /// console's `265F`: scope 12 on the player's body, scope 126 on his
    /// controller) opens or closes on this player's body or controller at
    /// `tick` (`lucy_script` `vm/scopes.rs`): the instance opened. A
    /// failure stops that script.
    pub fn change_scope(&mut self, tick: u32, change: &ScopeChange) -> Option<u16> {
        let target = change.target();
        if let Some(opened) = self.on_retained(target, |world| world.change_scope(tick, change)) {
            return opened;
        }
        if self.takes_body_message(target) {
            let script = self.body_script.as_mut()?;
            return match script.runtime.change_scope(change) {
                Ok(opened) => opened,
                Err(error) => {
                    self.drop_failed_script(&error.to_string());
                    None
                }
            };
        }
        self.controller_script
            .as_ref()
            .filter(|script| script.entity() == target)?;
        self.advance_controller(tick);
        let script = self.controller_script.as_mut()?;
        let opened = match script.change_scope(tick, change) {
            Ok(opened) => opened,
            Err(error) => {
                eprintln!("controller script of {:08X} stopped ({error})", self.owner);
                self.controller_script = None;
                None
            }
        };
        self.after_controller();
        opened
    }

    /// The player as the Workshop's values see him
    /// ([`crate::workshop`]): none until his body is in the world.
    pub fn workshop_view(&self, scene: &PreparedScene) -> Option<WorkshopView> {
        self.started?;
        let body = self.body?;
        let mover = self.mover.as_ref()?;
        let pose = mover.pose();
        let target = scene.body_target(body.definition, pose.position, pose.yaw, mover.crouched());
        let script = self
            .body_script
            .as_ref()
            .filter(|script| script.id == body.id);
        let vitals = match script {
            Some(script) => script.runtime.vitals(),
            None => self.plain_vitals.as_ref(),
        };
        // The meter `0B8B` and Set Ultimate Charge (`1DAB`) keep: #342e
        // of the cost #338e.
        let ultimate_charge =
            script
                .and_then(|script| script.runtime.snapshot())
                .map_or(0.0, |snapshot| {
                    let read = |id| {
                        snapshot
                            .variables
                            .get(&id)
                            .map_or(0.0, lucy_script::expr::to_float)
                    };
                    let cost = read(lucy_script::ultimate::ULT_COST);
                    if cost > 0.0 {
                        100.0 * read(lucy_script::ultimate::ULT_CHARGE) / cost
                    } else {
                        0.0
                    }
                });
        let command = self.input.last;
        let [right, forward] = pose.throttles.map(|throttle| f64::from(throttle) / 127.0);
        Some(WorkshopView {
            feet: pose.position,
            eye: target.eye,
            facing: command.map_or([target.yaw.sin(), 0.0, target.yaw.cos()], |command| {
                crate::hitscan::aim_direction(&command)
            }),
            velocity: pose.velocity,
            throttle: [-right, 0.0, forward],
            buttons: self.input.ran,
            on_ground: mover.on_ground(),
            alive: self.death.is_none(),
            hero: body.hero,
            health: vitals.map_or(0.0, Vitals::total),
            max_health: vitals.map_or(0.0, Vitals::maximum),
            ultimate_charge,
        })
    }

    /// The cooldown left on the current body's ability on logical button
    /// `button`, as its script has it; 0 without a body script.
    pub fn ability_cooldown(&self, button: i64) -> f64 {
        self.body_script
            .as_ref()
            .filter(|script| Some(script.id) == self.body.map(|body| body.id))
            .map_or(0.0, |script| script.runtime.ability_cooldown(button))
    }

    /// Workshop player variable `index` of this player: his controller's
    /// entity variable (`lucy_script::expr::workshop_variable`), a
    /// chase's value included. None without a controller script.
    pub fn workshop_variable(&self, index: u8) -> Option<ScriptValue> {
        Some(
            self.controller_script
                .as_ref()?
                .workshop_variable(i64::from(index)),
        )
    }

    /// [`Self::workshop_variable`], borrowed where the script holds it as
    /// it is.
    pub fn workshop_variable_ref(&self, index: u8) -> Option<std::borrow::Cow<'_, ScriptValue>> {
        Some(
            self.controller_script
                .as_ref()?
                .workshop_variable_ref(i64::from(index)),
        )
    }

    /// The controller's script at `tick`, before the Workshop's rules read
    /// his variables (a chase moves them with time).
    pub fn advance_controller_to(&mut self, tick: u32) {
        self.advance_controller(tick);
    }

    /// Set Workshop player variable `index` of this player. A failure stops
    /// the controller's script.
    pub fn set_workshop_variable(&mut self, index: u8, value: ScriptValue) {
        let Some(script) = &mut self.controller_script else {
            return;
        };
        if let Err(error) = script.set_workshop_variable(i64::from(index), value) {
            eprintln!("controller script of {:08X} stopped ({error})", self.owner);
            self.controller_script = None;
        }
        self.after_controller();
    }

    /// The mode entity played `request.graph` on this player's controller
    /// at `tick` (a Workshop Chase Variable's `1CCF`): whether his
    /// controller is its target. A failure stops the controller's script.
    pub fn play_script(&mut self, tick: u32, request: &PlayRequest) -> bool {
        if !self
            .controller_script
            .as_ref()
            .is_some_and(|script| script.entity() == request.target)
        {
            return false;
        }
        self.advance_controller(tick);
        let Some(script) = &mut self.controller_script else {
            return true;
        };
        if let Err(error) = script.play_script(request) {
            eprintln!("controller script of {:08X} stopped ({error})", self.owner);
            self.controller_script = None;
        }
        self.after_controller();
        true
    }

    /// The player and body the next dummy bot the current body's graphs
    /// make gets (the console's scope 12 there, on a re-pick).
    pub fn set_next_dummy(&mut self, next: Option<NextDummy>) {
        if let Some(script) = &mut self.body_script {
            script.runtime.set_next_dummy(next);
        }
    }

    /// The dummy bots the current body's graphs made or removed since the
    /// last call, for the match.
    pub fn take_dummy_changes(&mut self) -> Vec<DummyChange> {
        self.body_outputs(|runtime| runtime.take_dummy_changes())
    }

    /// The scope instances the current body's scope states opened or
    /// closed on their targets since the last call (the Training Partner
    /// console's scope 197 on a re-picked dummy), and the controller's on
    /// entities other than his body, for the match.
    pub fn take_scope_changes(&mut self) -> Vec<ScopeChange> {
        let mut changes = std::mem::take(&mut self.controller_scopes);
        changes.extend(self.body_outputs(|runtime| runtime.take_scope_changes()));
        changes
    }

    /// The match opened the scope instance `instance` on `target` for the
    /// scope state `source` of this player's current body or controller.
    pub fn scope_opened(&mut self, source: ScopeSource, target: u32, instance: u16) {
        if let Some(script) = self
            .controller_script
            .as_mut()
            .filter(|script| script.entity() == source.entity)
        {
            script.scope_opened(source, target, instance);
        } else if let Some(script) = &mut self.body_script {
            script.runtime.scope_opened(source, target, instance);
        }
    }

    /// The variables the current body's scope instances set in their scope
    /// states' instances since the last call (the console's `#940` on a
    /// re-pick), for the match.
    pub fn take_parent_writes(&mut self) -> Vec<ParentWrite> {
        self.body_outputs(|runtime| runtime.take_parent_writes())
    }

    /// The graphs the current body's ability graphs played on other
    /// bodies since the last call (Rocket Punch's `0D07`, Soundwave's
    /// `0ECA`), for the match to play there ([`Self::play_on_body`]).
    pub fn take_body_play_requests(&mut self) -> Vec<PlayRequest> {
        self.body_outputs(|runtime| runtime.take_play_requests())
    }

    pub fn take_entity_changes(&mut self) -> Vec<lucy_script::player::EntityChange> {
        self.body_outputs(|runtime| runtime.take_entity_changes())
    }

    /// Another body's ability graph played `request.graph` on this
    /// player's current body (`lucy_script` `vm/play.rs`
    /// `Plays::Others`): its body script plays it as the PlayScript would
    /// have, and its instance reaches every client in the body's frames,
    /// as the retail server's did (the client's own PlayScript on a
    /// networked instance runs only the base action, Workshop.md
    /// "WorkshopRuntime6"). Whether this body is its target; a failure
    /// stops the body's script.
    pub fn play_on_body(&mut self, request: &PlayRequest) -> bool {
        if self.current_body() != Some(request.target) {
            return self
                .on_retained(request.target, |world| world.play_on_body(request))
                .unwrap_or(false);
        }
        if !self.takes_body_message(request.target) {
            return false;
        }
        let Some(script) = self.body_script.as_mut() else {
            return false;
        };
        match script.runtime.play_script(request) {
            Ok(played) => {
                // Its states began at the script's frame, between two
                // commands: a movement mod among them acts from the next
                // frame on, as one begun in a command does (the client's
                // mods start at the statescript's frame + 1,
                // `lucy_physics::mover::modifiers`). Press Button `1381`'s
                // jump intent lasts that one frame.
                if played
                    && let Some(mover) = self.mover.as_mut()
                    && let Some(modifiers) = script.runtime.movement_modifiers()
                {
                    mover.track(script.frame, modifiers);
                }
                played
            }
            Err(error) => {
                self.drop_failed_script(&error.to_string());
                false
            }
        }
    }

    /// The player's controller and each hero he changed from since the
    /// last call (a pick that gave him a body of another hero, at once or
    /// at his respawn), for the match to remove what that hero left behind
    /// (`SpawnedEntities::remove_left_behind`). A death, a respawn as the
    /// same hero and a body a graph makes are no hero change.
    pub fn take_heroes_left(&mut self) -> Vec<(u32, u64)> {
        let owner = self.owner;
        std::mem::take(&mut self.heroes_left)
            .into_iter()
            .map(|hero| (owner, hero))
            .collect()
    }

    /// The knockbacks the current body's graphs reported since the last
    /// call (`STU_AFBB59E9`), for the match's knockback credit.
    pub fn take_knockbacks(&mut self) -> Vec<Knockback> {
        self.body_outputs(|runtime| runtime.take_knockbacks())
    }

    /// Body placements requested by his bodies' graphs since the last call.
    pub fn take_body_moves(&mut self) -> Vec<BodyMove> {
        self.body_outputs(|runtime| runtime.take_body_moves())
    }

    /// Apply a graph's placement only to a living body this player owns now.
    /// Retired body identities cannot move the replacement.
    pub fn apply_body_move(&mut self, body_move: &BodyMove) -> bool {
        if let Some(moved) =
            self.on_retained(body_move.body, |world| world.apply_body_move(body_move))
        {
            return moved;
        }
        if !self.world_started()
            || self.current_body() != Some(body_move.body)
            || self.death.is_some()
            || self.mover.is_none()
        {
            return false;
        }
        let yaw = body_move
            .facing
            .map(|[x, _, z]| (x.atan2(z) * 65_536.0 / std::f64::consts::TAU).round() as i32);
        self.teleport_current(body_move.position, yaw);
        true
    }

    /// A 21616 for the player's controller with a message other than hero
    /// select's: what the controller's instance named there sends (the
    /// action `STU_79A131B4`, 0x7FF789814C20, writes its host's entity and
    /// its own instance; the Training Partner picker's `1213` from the
    /// console's scope 126 there). Its parameters (`Parameters::rows`)
    /// go to the instance's entries; a parameter the client sends as an
    /// array of one value is that value, as the server's own sends carry
    /// it. A blob the server can't read is dropped.
    fn instance_message(&mut self, tick: u32, message: ClientGameMessage<'_>) {
        let Ok(instance) = u16::try_from(message.instance) else {
            return;
        };
        let Some(rows) = message.parameters.rows() else {
            tracing::debug!(
                target: "lucy::join",
                tick,
                guid = format_args!("{:016X}", message.guid),
                "game message with unread parameters"
            );
            return;
        };
        let parameters = rows
            .into_iter()
            .map(|(key, value)| (u32::from(key as u16), parameter_value(value)))
            .collect();
        self.advance_controller(tick);
        let owner = self.owner;
        let Some(script) = &mut self.controller_script else {
            return;
        };
        if let Err(error) = script.receive_in_instance(tick, instance, message.guid, parameters) {
            eprintln!("controller script of {owner:08X} stopped ({error})");
            self.controller_script = None;
        }
    }

    /// The aura changes the current body's ApplyAura states made, for the
    /// match to hand to their targets.
    pub fn take_body_aura_changes(&mut self) -> Vec<AuraChange> {
        if !self.world_started() {
            return Vec::new();
        }
        self.body_outputs(|runtime| runtime.take_aura_changes())
    }

    /// The player's body `dealer` dealt `amount` of damage or healing
    /// (`dealt`) to `target`, a body of definition `target_body`, in a
    /// health change tagged `tags`, taking `drained` from the target's
    /// named pools: when `dealer` is his living body still, it takes
    /// `0012.025` (or `0044.025`), as from the retail server, and its graph
    /// `0B8B` charges the ultimate for it (`lucy_script::ultimate`). A hit
    /// of a body he no longer has (a projectile that lands after his hero
    /// change; upstream `fa6b15e8`, `f0da195e`) charges nothing: the body
    /// that fired it is gone, and its new one didn't deal it. The body
    /// learns the target's authored target tags first (`0B8B` rid45 tests
    /// `02ED`, rid50 `03C3`, rid85 `011E`).
    #[allow(clippy::too_many_arguments)]
    pub fn dealt(
        &mut self,
        graphs: &GraphStore,
        dealer: u32,
        target: u32,
        target_body: Option<u64>,
        amount: f64,
        tags: &DamageTags,
        dealt: lucy_script::ultimate::Dealt,
        drained: &[(u64, f64)],
    ) {
        if self.death.is_some() || amount <= 0.0 {
            return;
        }
        let Some(body) = self.body.filter(|body| body.id.entity == dealer) else {
            return;
        };
        let failure = self
            .body_script
            .as_mut()
            .filter(|script| script.id == body.id)
            .and_then(|script| {
                let target_tags = target_body
                    .and_then(|body| graphs.bodies().get(&body))
                    .and_then(|body| body.target_tags.clone())
                    .unwrap_or_default();
                script.runtime.set_victim_tags(target, target_tags);
                let (message, parameters) =
                    lucy_script::ultimate::dealt_message(target, amount, tags, dealt, drained);
                script
                    .runtime
                    .receive_message(body.id.entity, message, parameters)
                    .err()
            });
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
    }

    /// The source of a health change the player's body instigated (its
    /// `m_7B93233C`: a Biotic Orb, whose auras `1101`/`1102` heal or hurt
    /// through the bodies' own graphs) dealt `amount` to `target`: it
    /// takes the same `0012.025` (or `0044.025`) as the body
    /// ([`Self::dealt`]), which the orb's `10FF`/`1100` rid15 counts
    /// against its pool, whether or not the body still lives. It goes with
    /// the body's messages ([`Self::take_messages`]), from the source
    /// itself (assumption: retail's sender isn't known; the orbs' entries
    /// don't filter it).
    pub fn source_dealt(
        &mut self,
        source: u32,
        target: u32,
        amount: f64,
        tags: &DamageTags,
        dealt: lucy_script::ultimate::Dealt,
    ) {
        if amount <= 0.0 {
            return;
        }
        let (message, parameters) =
            lucy_script::ultimate::dealt_message(target, amount, tags, dealt, &[]);
        self.modified.push(GameMessage {
            sender: source,
            target: source,
            message,
            parameters,
        });
    }

    /// The hero the controller's graph forced on him
    /// ([`lucy_script::controller::ControllerScript::forced_hero`]):
    /// `0C90`'s StateHero plays #940e, and the server makes the body, as
    /// for a pick: a living body changes where it stands, a dead one's
    /// respawn plays it. The skin is his card's.
    pub fn change_to_forced_hero(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        now: Duration,
        quanta: u32,
    ) -> io::Result<()> {
        let Some(hero) = self
            .forced_hero
            .take()
            .and_then(|hero| scene.heroes().get(hero))
        else {
            return Ok(());
        };
        let skin = viewer
            .card
            .skins
            .get(&hero.guid)
            .copied()
            .unwrap_or_default();
        if self.death.is_some() {
            self.respawn_hero = Some((hero.guid, skin));
            return Ok(());
        }
        if self.body.is_some_and(|body| body.hero == hero.guid) {
            return Ok(());
        }
        match self.next_body(now) {
            Some(entity) => self.switch(scene, viewer, tick, quanta, entity, (hero, skin), true)?,
            // Every id of his body ring is still reserved: next tick.
            None => self.forced_hero = Some(hero.guid),
        }
        Ok(())
    }

    /// Once `0C8E`'s countdown sends `0685`, revive the possessed body at
    /// its spawn (`0C90` node 4 / `13C1` node 73, `STU_621AF478`).
    /// Its entity, component, script instances and variables survive; only
    /// a different hero picked while dead needs a new body. A Workshop
    /// Resurrect revives this body where it lies, without a hero change.
    pub fn respawn_due(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        now: Duration,
        quanta: u32,
    ) -> io::Result<bool> {
        let Some(death) = self.death else {
            return Ok(false);
        };
        let counting = self
            .body_script
            .as_ref()
            .is_some_and(|script| script.id == death.body && script.runtime.counts_respawn());
        let due = death.due.unwrap_or_else(|| {
            if counting {
                Duration::MAX
            } else {
                death.died_at.saturating_add(scene.respawn_time())
            }
        });
        if now < due {
            return Ok(false);
        }
        let Some(body) = self.body.filter(|body| body.id == death.body) else {
            self.death = None;
            return Ok(false);
        };
        let resurrect = death.revive_at.is_some();
        if let Some((guid, skin)) = self
            .respawn_hero
            .filter(|(guid, _)| !resurrect && *guid != body.hero)
        {
            let Some(entity) = self.next_body(now) else {
                if let Some(death) = &mut self.death {
                    death.due = Some(now.saturating_add(RESPAWN_RETRY));
                }
                return Ok(false);
            };
            let hero = scene
                .heroes()
                .get(guid)
                .ok_or_else(|| invalid("the dead body's hero is unknown"))?;
            self.switch(scene, viewer, tick, quanta, entity, (hero, skin), false)?;
            self.revived(true);
        } else {
            let placement = (!resurrect)
                .then(|| self.spawn_placement(scene, viewer))
                .transpose()?;
            self.revive_current(placement, !resurrect);
        }
        Ok(true)
    }

    /// A new round puts the player back in his team's spawn room: a new
    /// body of his hero there, dead or alive. With `select` hero select
    /// opens too, as before the second side of an Assault, Escort or Hybrid
    /// match (game-rules.md 2), and stays open while the heroes assemble. A
    /// player without a hero keeps waiting in hero select. True when he got
    /// a new body. Retail's round/side-swap body and charge lifecycle is
    /// unverified; this path is deliberately separate from a death's revive.
    pub fn spawn_again(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        now: Duration,
        quanta: u32,
        select: bool,
    ) -> io::Result<bool> {
        if select {
            self.assembling = true;
        }
        let Some(body) = self.body else {
            return Ok(false);
        };
        let Some(entity) = self.next_body(now) else {
            return Ok(false);
        };
        let (guid, skin) = self.respawn_hero.unwrap_or((body.hero, body.skin));
        let hero = scene
            .heroes()
            .get(guid)
            .ok_or_else(|| invalid("the body's hero is unknown"))?;
        self.switch(scene, viewer, tick, quanta, entity, (hero, skin), false)?;
        self.revived(true);
        if select && self.can_handle_game_message() {
            // `288B` opens as on the client's H; it stays shown open while
            // the heroes assemble.
            self.select_request(tick, SelectRequest::OpenOrClose(true));
            self.keep_open = true;
            self.queue_controller(scene, tick, None)?;
        }
        Ok(true)
    }

    fn spawn_placement(
        &self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
    ) -> io::Result<([f64; 3], i32)> {
        if let Some(placement) = self.placement {
            return Ok(placement);
        }
        let (position, degrees) = scene
            .map()
            .spawn_point_in(viewer.team, viewer.spawn, viewer.room)
            .ok_or_else(|| invalid("no spawn for the selected hero"))?;
        Ok((
            position,
            (degrees * 65536.0 / 360.0).round_ties_even() as i32,
        ))
    }

    /// The server-native part of `STU_621AF478`: restore the existing
    /// body's pools and life flag, optionally placing it at a spawn pose.
    /// Both the countdown stand-in and Workshop's World::revive reach here.
    /// The controller chain can later supply its evaluated position/heading
    /// here instead of the stand-in's spawn selection. The surviving graphs
    /// handle `0013` and end their death/camera/ability states.
    fn revive_current(&mut self, placement: Option<([f64; 3], i32)>, respawn: bool) {
        if let Some((position, yaw)) = placement {
            self.teleport_current(position, Some(yaw));
            self.spawn_view = self
                .body
                .filter(|_| !self.headless)
                .map(|body| (body.id, yaw));
        } else if let Some(position) = self.mover.as_ref().map(|mover| mover.pose().position) {
            // A resurrection in place still ends native motion/velocity;
            // it does not turn the view or change the corpse's heading.
            self.teleport_current(position, None);
        }
        self.death = None;
        self.attackers.clear();
        self.knocks = KnockCredit::default();
        self.spawn_room = None;
        self.respawn_hero = None;
        let pose = self.mover.as_ref().map(Mover::pose);
        if let Some(script) = &mut self.body_script {
            let placed = pose.map_or(Ok(()), |pose| script.runtime.placed(pose));
            if let Some(vitals) = script.runtime.vitals_mut() {
                vitals.revive();
            }
            if let Err(error) = placed.and_then(|()| script.runtime.health_changed()) {
                self.drop_failed_script(&error.to_string());
            }
        } else if let Some(vitals) = &mut self.plain_vitals {
            vitals.revive();
        }
        self.body_health += 1;
        self.revived(respawn);
    }

    /// `0013.025` notifies the surviving graphs of the native revive.
    /// `00C6` distinguishes a respawn (the `01CA` respawn line) from a
    /// resurrection in place. `0B8B` also honors spawn-with-ultimate here.
    fn revived(&mut self, respawn: bool) {
        let Some(script) = &mut self.body_script else {
            return;
        };
        if let Err(error) = script.runtime.receive_message(
            0,
            REVIVED,
            Variables::from([(REVIVED_RESPAWN, ScriptValue::Bool(respawn))]),
        ) {
            self.drop_failed_script(&error.to_string());
        }
    }

    /// The game messages the player's graphs sent other entities since the
    /// last call, for the match to route ([`crate::messages`]): his current
    /// body's (match.py `queue_body_message`), while other clients get the
    /// body (`_shown`), the notices of its modifiers' changes, then his
    /// controller's (`0C90` st5/st21/st70's `068E`, `070B`, `08BE` to
    /// every entity after a pick, `06FF` to the mode).
    pub fn take_messages(&mut self) -> Vec<GameMessage> {
        let mut messages = self.take_body_messages();
        self.for_retained(|world| messages.extend(world.take_body_messages()));
        messages.append(&mut self.modified);
        if let Some(controller) = &mut self.controller_script {
            messages.extend(controller.take_messages());
        }
        messages
    }

    /// The ends of his body's persistent sends to other entities since the
    /// last call, with those its stopped scripts held, for the match to
    /// route with his messages ([`crate::messages::deliver`]).
    pub fn take_message_ends(&mut self) -> Vec<MessageEnd> {
        let mut ends = std::mem::take(&mut self.retired_sends);
        if self.world_started() {
            ends.extend(self.body_outputs(|runtime| runtime.take_message_ends()));
        }
        ends
    }

    /// Whether his body's script holds the message `end` names to its
    /// target now ([`OwnerBodyRuntime::held_sends`]).
    pub fn holds_send(&self, end: &MessageEnd) -> bool {
        self.body_script.as_ref().is_some_and(|script| {
            script.id.entity == end.sender && script.runtime.held_sends().contains(end)
        })
    }

    /// The ends of what he holds as he leaves the match: his body goes, and
    /// its sends with it (his `08AE` to the capture point he stands on).
    pub fn end_sends(&mut self) -> Vec<MessageEnd> {
        let mut ends = self.take_message_ends();
        if let Some(script) = &self.body_script {
            ends.extend(script.runtime.held_sends());
        }
        ends
    }

    /// His body's persistent sends' new parameters since the last call
    /// ([`crate::messages::deliver_updates`]).
    pub fn take_message_updates(&mut self) -> Vec<GameMessage> {
        if !self.world_started() {
            return Vec::new();
        }
        self.body_outputs(|runtime| runtime.take_message_updates())
    }

    fn take_body_messages(&mut self) -> Vec<GameMessage> {
        if !self.world_started() {
            return Vec::new();
        }
        let Some(script) = self.body_script.as_mut() else {
            return Vec::new();
        };
        let mut messages = script.runtime.take_messages();
        // The mode body script's `0685`: the dead body may respawn now.
        // Retail's mode graph takes it (`0C8F`, then `0687` to the
        // controller, whose `0C90` revives the body); this native delivery
        // currently applies the chosen spawn directly.
        let sender = script.id;
        let revived = script.runtime.take_revive();
        messages.retain(|message| {
            let ready = message.message == RESPAWN_READY && message.target == GAME_MODE_ENTITY;
            if ready && let Some(death) = self.death.as_mut().filter(|death| death.body == sender) {
                death.due.get_or_insert(Duration::ZERO);
            }
            !ready
        });
        // Its graphs revived it (the Workshop's Resurrect, `0C8E` rid76):
        // back at once where the body lies, on this same component and id.
        let feet = self.mover.as_ref().map(|mover| mover.pose().position);
        if revived && let Some(death) = self.death.as_mut().filter(|death| death.body == sender) {
            death.due = Some(Duration::ZERO);
            death.revive_at = feet;
        }
        messages
    }

    /// The stats the player's graphs counted since the last call: his
    /// body's (TrackStat, TrackStatTime in its hero and ability graphs) and
    /// his controller's (`0215`, `0C90`), for the match's stat table.
    pub fn take_tracked_stats(&mut self) -> Vec<TrackedStat> {
        let mut stats = self.body_outputs(|runtime| runtime.take_tracked_stats());
        if let Some(controller) = &mut self.controller_script {
            stats.extend(controller.take_tracked_stats());
        }
        stats
    }

    /// The voice lines the current body says since the last call, by its
    /// hero's voice set ([`lucy_script::voice_lines`]): for the criteria its
    /// graphs raised on it or its controller (the communication wheel's
    /// lines, the pain lines after a hit, the respawn line), and those its
    /// server-only voice stimulus states and its controller's said (the
    /// elimination lines, the line after a third kill). A dead body says
    /// only its death cries.
    pub fn take_voice_lines(&mut self, tick: u32) -> Vec<VoiceLine> {
        if !self.world_started() {
            return Vec::new();
        }
        let Some(script) = self.body_script.as_mut() else {
            return Vec::new();
        };
        let dead = self.death.is_some();
        let mut lines: Vec<VoiceLine> = script
            .runtime
            .take_criteria()
            .into_iter()
            .filter(|criteria| !dead || is_death_cry(criteria.identifier))
            .filter_map(|criteria| script.runtime.answer_criteria(criteria, tick))
            .collect();
        let mut said = script.runtime.take_voices();
        let id = script.id;
        // The controller's `0215` waits 1.6 s after a third kill before its
        // line (st3 → st28): its clock runs on with the match's.
        let stopped =
            self.controller_script
                .as_mut()
                .and_then(|controller| match controller.advance(tick) {
                    Ok(_) => {
                        said.extend(controller.take_voices());
                        None
                    }
                    Err(error) => Some(error),
                });
        if let Some(error) = stopped {
            eprintln!("controller script of {:08X} stopped ({error})", self.owner);
            self.controller_script = None;
        }
        let Some(body) = self.body.filter(|body| body.id == id) else {
            return Vec::new();
        };
        if !dead {
            lines.extend(said);
        }
        lines.retain(|line| line.speaker == body.id.entity);
        lines
    }

    /// Where the player's body stands, alive or dead, while it is in the
    /// world: where he hears voice lines from.
    pub fn hearing_position(&self) -> Option<[f64; 3]> {
        self.started?;
        self.body?;
        Some(self.mover.as_ref()?.pose().position)
    }

    /// Whether this client's current body runs a script that takes messages
    /// sent to `target` (match.py `_message_player`).
    fn takes_body_message(&self, target: u32) -> bool {
        self.world_started()
            && ((self.current_body() == Some(target) && self.body_script.is_some())
                || self
                    .retained
                    .get(&target)
                    .is_some_and(|slot| slot.script.is_some()))
    }

    /// Whether this player's graphs are entity `entity`'s: his current
    /// body's or his controller's.
    pub fn runs(&self, entity: u32) -> bool {
        self.takes_body_message(entity)
            || self
                .controller_script
                .as_ref()
                .is_some_and(|script| script.entity() == entity)
    }

    /// The entities whose graphs this player runs now ([`Self::runs`]).
    pub fn script_entities(&self) -> Vec<u32> {
        let body = self
            .current_body()
            .filter(|&body| self.takes_body_message(body));
        let controller = self
            .controller_script
            .as_ref()
            .map(ControllerScript::entity);
        body.into_iter()
            .chain(controller)
            .chain(
                self.retained
                    .iter()
                    .filter_map(|(&entity, slot)| slot.script.as_ref().map(|_| entity)),
            )
            .collect()
    }

    /// A game message at `tick` ([`crate::messages`]) to the player's body
    /// or controller, whichever it names, or to both but its sender
    /// ([`EVERY_ENTITY`]). `players`: the room's controllers and teams, as
    /// the controller graph's filters know them.
    pub fn receive_message(&mut self, tick: u32, players: &[(u32, i64)], message: &GameMessage) {
        let controller = self
            .controller_script
            .as_ref()
            .map(ControllerScript::entity);
        if message.target == EVERY_ENTITY {
            if self
                .current_body()
                .is_some_and(|body| body != message.sender)
            {
                self.receive_current_body_message(message);
            }
            self.for_retained(|world| {
                if world
                    .current_body()
                    .is_some_and(|body| body != message.sender)
                {
                    world.receive_current_body_message(message);
                }
            });
            if controller.is_some_and(|controller| controller != message.sender) {
                self.receive_controller_message(tick, players, message);
            }
        } else if !self.receive_body_message(message) && controller == Some(message.target) {
            self.receive_controller_message(tick, players, message);
        }
    }

    /// A persistent sender let its message to the player's body or
    /// controller go.
    pub fn end_message(&mut self, end: &MessageEnd) {
        if self.end_body_message(end) {
            return;
        }
        let owner = self.owner;
        let Some(script) = self
            .controller_script
            .as_mut()
            .filter(|script| script.entity() == end.target)
        else {
            return;
        };
        if let Err(error) = script.end_message(end.sender, end.message) {
            eprintln!("controller script of {owner:08X} stopped ({error})");
            self.controller_script = None;
        }
    }

    /// A message to the current body (match.py `deliver_body_messages`):
    /// its entries run now; a failure stops the body's script. False when
    /// the message is not for this body.
    fn receive_body_message(&mut self, message: &GameMessage) -> bool {
        if self.current_body() != Some(message.target) {
            return self
                .on_retained(message.target, |world| world.receive_body_message(message))
                .unwrap_or(false);
        }
        if !self.takes_body_message(message.target) {
            return false;
        }
        self.receive_current_body_message(message)
    }

    /// A persistent sender let its message go for the current body
    /// (`lucy_script` `World::end_message`): its receiving states that
    /// held it go back to idle now; a failure stops the body's script.
    /// False when the end is not for this body.
    fn end_body_message(&mut self, end: &MessageEnd) -> bool {
        if self.current_body() != Some(end.target) {
            return self
                .on_retained(end.target, |world| world.end_body_message(end))
                .unwrap_or(false);
        }
        if !self.takes_body_message(end.target) {
            return false;
        }
        let Some(script) = &mut self.body_script else {
            return false;
        };
        if let Err(error) = script.runtime.end_message(end.sender, end.message) {
            self.drop_failed_script(&error.to_string());
        }
        true
    }

    /// match.py `_send_board`: the player's board numbers again when they
    /// changed, at most every STATS_EVERY, once his controller went out.
    pub fn send_board(&mut self, now: Duration, board: impl FnOnce() -> WorldComponent) {
        if !self.can_handle_game_message() || now < self.board.next {
            return;
        }
        let values = board();
        if self.board.sent.as_ref() == Some(&values) {
            return;
        }
        self.board.next = now.saturating_add(STATS_EVERY);
        self.board.revision += 1;
        self.push(Record::new(
            EntityUpdate {
                entity: self.owner,
                operation: Some(Operation::Update(vec![values.clone()])),
                ..EntityUpdate::default()
            },
            Delivery::Board {
                revision: self.board.revision,
            },
        ));
        self.board.sent = Some(values);
        self.remove_stale();
    }

    /// projectiles.py `Projectiles.update` for the player's shots: their
    /// flights, confirmations and releases at `tick`. What they ask of the
    /// room waits for [`crate::combat::deliver_projectiles`]. An
    /// explosion's push on his own body ([`FlightEnd::knockback`]) goes to
    /// his mover for its next posed frame, and the owner corrections carry
    /// it to his client. A body another one is controlled instead of still
    /// flies what it fired.
    pub fn advance_projectiles(
        &mut self,
        tick: u32,
        mut step: impl FnMut(
            u32,
            Option<(ProjectileActorKey, u32)>,
            &mut ProjectileFlight,
            &mut dyn OwnerBodyRuntime,
        ) -> io::Result<Option<FlightEnd>>,
    ) -> io::Result<()> {
        let mut result = self.advance_body_projectiles(tick, &mut step);
        self.for_retained(|world| {
            if result.is_ok() {
                result = world.advance_body_projectiles(tick, &mut step);
            }
        });
        result
    }

    fn advance_body_projectiles(
        &mut self,
        tick: u32,
        step: &mut impl FnMut(
            u32,
            Option<(ProjectileActorKey, u32)>,
            &mut ProjectileFlight,
            &mut dyn OwnerBodyRuntime,
        ) -> io::Result<Option<FlightEnd>>,
    ) -> io::Result<()> {
        let pushable = self.can_be_damaged();
        let Some(script) = &mut self.body_script else {
            return Ok(());
        };
        if script.completed_at != Some(tick) {
            script.completed_flights.clear();
            script.completed_at = Some(tick);
        }
        let birth = script.projectile_birth;
        let completed = &mut script.completed_flights;
        let mover = &mut self.mover;
        let knocks = &mut self.knocks;
        let id = script.id;
        let runtime = &mut script.runtime;
        let mut advance = |physical: &mut PhysicalProjectile| {
            let identity = physical.token.zip(physical.entity).map(|(token, entity)| {
                (
                    ProjectileActorKey {
                        shot: (id, token),
                        index: physical.index,
                    },
                    entity,
                )
            });
            let result = step(id.entity, identity, &mut physical.flight, &mut **runtime);
            if let (
                Ok(Some(FlightEnd {
                    knockback: Some(knockback),
                    ..
                })),
                Some(mover),
            ) = (&result, mover.as_mut().filter(|_| pushable))
            {
                // Catch-up can end at a command before the room target.
                // Native 4C01F0 queues at that impact command and the mover
                // consumes the impulse at the following command. A target
                // already posed needs owner replay; this queue cannot rewind.
                let impact_frame = physical.flight.owner_impact_frame().unwrap_or(tick);
                let apply_frame = impact_frame.saturating_add(1);
                tracing::debug!(
                    target: "lucy::hits",
                    body = format_args!("{:08X}", id.entity),
                    projectile_tick = tick,
                    impact_frame,
                    command_frame = ?mover.pose().frame,
                    apply_frame,
                    impulse = ?knockback,
                    "own projectile impulse queued"
                );
                mover.push_at(apply_frame, *knockback);
                knocks.own_push();
            }
            result
        };
        let mut deliveries = Vec::new();
        let projectiles = &mut script.projectiles;
        let events = &mut self.projectile_events;
        let mut children = Vec::new();
        script.flights.retain_mut(|physical| {
            let result = advance(physical);
            let shot = physical.shot;
            children.extend(physical.flight.take_expiry_children().enumerate().map(
                move |(index, flight)| PhysicalProjectile {
                    // These are the accepted unshown native child flights,
                    // not another network launch or a fabricated actor id.
                    token: None,
                    shot,
                    index: index as u8,
                    entity: None,
                    flight,
                },
            ));
            if matches!(&result, Ok(Some(_))) {
                if let Some(actor) = physical.actor(id, birth) {
                    completed.push(CompletedProjectile { actor, shot });
                }
            }
            if let Some(token) = physical.token.filter(|token| token.is_server()) {
                let (exploded, drain) = match &result {
                    Ok(None) => return true,
                    Ok(Some(end)) => (
                        end.exploded.then(|| end.point.map(|value| value as f32)),
                        true,
                    ),
                    Err(_) => (None, false),
                };
                events.push((
                    id,
                    ProjectileEvent::ServerEnded {
                        token,
                        index: physical.index,
                        exploded,
                        drain,
                    },
                ));
                return false;
            }
            let (Some(token), Some(projectiles)) = (physical.token, projectiles.as_mut()) else {
                return matches!(result, Ok(None));
            };
            match result {
                Ok(None) => true,
                Ok(Some(end)) => {
                    projectiles.flight_ended(
                        token,
                        physical.index,
                        tick,
                        end.exploded.then_some(end.point),
                    );
                    false
                }
                Err(_) => {
                    projectiles.cancel(token, physical.index, &mut deliveries);
                    false
                }
            }
        });
        // Preserve native catch-up: an expiry child born before this target
        // advances through the remaining command frames; one born now waits.
        children.retain_mut(|physical| {
            !physical.flight.needs_advance(tick) || matches!(advance(physical), Ok(None))
        });
        script.flights.extend(children);
        let Some(projectiles) = &mut script.projectiles else {
            return Ok(());
        };
        deliveries.extend(projectiles.advance(tick));
        self.projectile_events.extend(
            projectiles
                .take_events()
                .into_iter()
                .map(|event| (id, event)),
        );
        self.queue_projectiles(id, deliveries)
    }

    /// The projectiles the player fired since the last call, for the other
    /// clients (projectiles.py `fired`: `_show_others`).
    pub fn take_fired(&mut self) -> Vec<FiredProjectile> {
        let mut fired = Vec::new();
        for script in self.scripts_mut() {
            fired.append(&mut script.fired);
        }
        fired
    }

    /// projectiles.py `_show_others` for this client: another player's
    /// projectile, when this client has his body's statescript; and this
    /// player's own server projectile ([`ServerCopies`]), when his body's
    /// script fired it.
    pub(crate) fn show_projectile(&mut self, fired: &FiredProjectile, tick: u32) {
        if !self.world_started() {
            return;
        }
        let own = self
            .script_for(fired.body)
            .filter(|_| fired.token.is_server());
        if let Some(script) = own {
            let has_base = script.stream.base().is_some();
            for (update, delivery) in self.server_copies.show(fired, has_base, tick) {
                self.push(Record::new(update, Delivery::ServerSeen(delivery)));
            }
            return;
        }
        for (update, delivery) in self.others.show_projectile(fired, tick) {
            self.push(Record::new(update, Delivery::Other(delivery)));
        }
    }

    pub(crate) fn take_projectile_events(&mut self) -> Vec<(BodyId, ProjectileEvent)> {
        std::mem::take(&mut self.projectile_events)
    }

    /// Bind the room-assigned native ids before actor admission or fanout.
    /// Leased ids already name f/index and are never selected from ACKs.
    pub(crate) fn set_projectile_entities(&mut self, (body, token): ShotKey, entities: &[u32]) {
        if let Some(script) = self.script_for_mut(body) {
            for physical in script
                .flights
                .iter_mut()
                .filter(|physical| physical.token == Some(token))
            {
                physical.entity = Some(entities[usize::from(physical.index)]);
            }
        }
    }

    /// Active physical actors and this tick's terminal snapshots. Returning
    /// an iterator avoids a temporary allocation for each player's flights.
    pub(crate) fn projectile_flights(
        &self,
        tick: u32,
    ) -> impl Iterator<Item = ProjectileActorFlight> + '_ {
        self.scripts().flat_map(move |script| {
            let completed = if script.completed_at == Some(tick) {
                script.completed_flights.len()
            } else {
                0
            };
            script
                .flights
                .iter()
                .filter_map(move |physical| physical.actor(script.id, script.projectile_birth))
                .chain(
                    script.completed_flights[..completed]
                        .iter()
                        .map(|finished| finished.actor),
                )
        })
    }

    /// Source context for a successfully admitted actor's once-only native
    /// output, including an actor born and completed in the same tick.
    pub(crate) fn projectile_shot(
        &self,
        key: ProjectileActorKey,
    ) -> Option<lucy_script::vm::ShotEvent> {
        let script = self.script_for(key.shot.0)?;
        script
            .projectiles
            .as_ref()
            .and_then(|owner| {
                owner.canonical_entity(key.token(), key.index())?;
                owner.shot(key.token())
            })
            .or_else(|| {
                script
                    .flights
                    .iter()
                    .find(|physical| {
                        physical.token == Some(key.token()) && physical.index == key.index()
                    })
                    .map(|physical| physical.shot)
            })
            .or_else(|| {
                script
                    .completed_flights
                    .iter()
                    .find(|finished| finished.actor.key == key)
                    .map(|finished| finished.shot)
            })
    }

    /// Birth feedback for the exact body that fired: the controlled one, or
    /// one of the player's others (the mech the pilot just left).
    pub fn publish_projectile_output(
        &mut self,
        key: ProjectileActorKey,
        entity: u32,
    ) -> io::Result<bool> {
        if key.index() != 0 {
            return Ok(false);
        }
        let Some(shot) = self.projectile_shot(key) else {
            return Ok(false);
        };
        let Some(script) = self.script_for_mut(key.shot.0) else {
            return Ok(false);
        };
        script.runtime.publish_projectile_output(shot, entity)
    }

    /// Explicit graph removal cancels only a still-active physical index.
    /// An already completed flight keeps its first terminal outcome.
    pub(crate) fn end_projectile_flight(&mut self, key: ProjectileActorKey) -> io::Result<bool> {
        let Some(script) = self.script_for_mut(key.shot.0) else {
            return Ok(false);
        };
        let Some(index) = script.flights.iter().position(|physical| {
            physical.token == Some(key.token()) && physical.index == key.index()
        }) else {
            return Ok(false);
        };
        script.flights.remove(index);
        let id = script.id;
        let mut deliveries = Vec::new();
        if !key.token().is_server()
            && let Some(owner) = &mut script.projectiles
        {
            owner.cancel(key.token(), key.index(), &mut deliveries);
            let events = owner.take_events();
            self.projectile_events
                .extend(events.into_iter().map(|event| (id, event)));
        }
        self.queue_projectiles(id, deliveries)?;
        Ok(true)
    }

    /// A projectile graph changes only its own index's native speed scale.
    pub(crate) fn set_projectile_flight_speed(&mut self, key: ProjectileActorKey, scale: f64) {
        if let Some(script) = self.script_for_mut(key.shot.0) {
            for physical in script.flights.iter_mut().filter(|physical| {
                physical.token == Some(key.token()) && physical.index == key.index()
            }) {
                physical.flight.set_speed_scale(scale);
            }
        }
    }

    /// The skin theme of the player's body (match.py `Player.skin`).
    pub(crate) fn skin(&self) -> SkinTheme {
        self.body.map(|body| body.skin).unwrap_or_default()
    }

    /// His body's team bit (`scene::player_team_bit`); none without a body.
    pub(crate) fn team_bit(&self) -> Option<u64> {
        self.body.map(|body| body.team_bit)
    }

    /// The player's controller entity.
    pub fn owner(&self) -> u32 {
        self.owner
    }

    /// The player's Biotic Fields that still run.
    pub(crate) fn live_fields(&self) -> Vec<ShotKey> {
        self.scripts()
            .filter_map(|script| Some((script.id, script.projectiles.as_ref()?)))
            .flat_map(|(id, projectiles)| projectiles.fields().map(move |token| (id, token)))
            .collect()
    }

    /// `_ObservedProjectile.finish` for this client's copy of another
    /// player's shot.
    pub(crate) fn finish_projectile(
        &mut self,
        key: ProjectileActorKey,
        tick: u32,
        explode: bool,
        drain: bool,
    ) {
        self.others.finish_projectile(key, tick, explode, drain);
    }

    /// A server projectile's flight ended (`ProjectileEvent::ServerEnded`):
    /// this client's copy of it, another player's or its own, finishes.
    pub(crate) fn finish_server_projectile(
        &mut self,
        key: ProjectileActorKey,
        tick: u32,
        exploded: Option<[f32; 3]>,
        drain: bool,
    ) {
        self.others
            .finish_server_projectile(key, tick, exploded, drain);
        self.server_copies.finish(key, tick, exploded, drain);
    }

    /// The same physical actor's frame fans out to its canonical copy and
    /// that index's owner lease aliases, never to sibling projectiles.
    pub(crate) fn set_projectile_frame(&mut self, key: ProjectileActorKey, frame: &PlacedFrame) {
        if let Some(owner) = self
            .script_for_mut(key.shot.0)
            .and_then(|script| script.projectiles.as_mut())
        {
            owner.set_frame(key.token(), key.index(), frame);
        }
        self.others.set_projectile_frame(key, frame);
        self.server_copies.set_frame(key, frame);
    }

    /// `_ObservedProjectile.advance` for this client's copies.
    pub(crate) fn advance_observed(&mut self, tick: u32) {
        let records = self.others.advance_projectiles(tick);
        for (update, delivery) in records {
            self.push(Record::new(update, Delivery::Other(delivery)));
        }
        for (update, delivery) in self.bot_views.advance_rockets(tick) {
            self.push(Record::new(update, Delivery::BotSeen(delivery)));
        }
        let (current, retained) = (self.body_script.as_ref(), &self.retained);
        let source = |id| {
            script_among(current, retained, id)
                .map(|script| script.stream.base().map(|(_, base)| base))
        };
        for (update, delivery) in self.server_copies.advance(tick, source) {
            self.push(Record::new(update, Delivery::ServerSeen(delivery)));
        }
        let owner_frames: Vec<_> = self
            .scripts_mut()
            .filter_map(|script| {
                let id = script.id;
                Some((id, script.projectiles.as_mut()?.take_frames()))
            })
            .collect();
        for (id, frames) in owner_frames {
            match frames {
                Ok(frames) => {
                    for (update, token, _, last, serial) in frames {
                        self.push(Record::new(
                            update,
                            Delivery::ProjectileFrame {
                                id,
                                token,
                                last,
                                serial,
                            },
                        ));
                    }
                }
                Err(error) => eprintln!("owner projectile frames failed ({error})"),
            }
        }
        self.remove_stale();
    }

    /// projectiles.py `_show_others` for a firing bot's rocket.
    pub(crate) fn show_bot_rocket(
        &mut self,
        rocket: &SeenRocket,
        tick: u32,
        next_id: impl FnOnce() -> u32,
    ) {
        if !self.world_started() {
            return;
        }
        for (update, delivery) in self.bot_views.show_rocket(rocket, tick, next_id) {
            self.push(Record::new(update, Delivery::BotSeen(delivery)));
        }
    }

    /// projectiles.py `flown` for a bot's rocket that landed.
    pub(crate) fn finish_bot_rocket(&mut self, rocket: u64, tick: u32) {
        self.bot_views.finish_rocket(rocket, tick);
    }

    /// `_deliver_field` for this client, once it is in the world.
    pub(crate) fn deliver_field(
        &mut self,
        field: &FieldDeliver<'_>,
        ids: &mut crate::projectiles::FieldIds,
    ) {
        if !self.world_started() {
            return;
        }
        for (update, delivery) in self.fields.deliver(field, ids) {
            self.push(Record::new(update, Delivery::Field(delivery)));
        }
    }

    /// The field graph's frame changed: the field's copies get it
    /// (`FieldArrived.send`).
    pub(crate) fn refresh_field(&mut self, shot: ShotKey, frame: &PlacedFrame) {
        match self.fields.refresh(shot, frame) {
            Ok(records) => {
                for (update, delivery) in records {
                    self.push(Record::new(update, Delivery::Field(delivery)));
                }
            }
            Err(error) => eprintln!("a Biotic Field frame failed ({error})"),
        }
    }

    /// The field's graph removed it: its shot ends (the canister goes)
    /// when it is this player's.
    pub(crate) fn end_field(&mut self, (body, token): ShotKey) {
        let Some(script) = self.body_script.as_mut().filter(|script| script.id == body) else {
            return;
        };
        let Some(projectiles) = &mut script.projectiles else {
            return;
        };
        let deliveries = projectiles.end_field(token);
        if let Err(error) = self.queue_projectiles(body, deliveries) {
            eprintln!("a Biotic Field's canister did not go ({error})");
        }
    }

    /// `_end`: the fields of the shots that no longer run go.
    pub(crate) fn end_fields(&mut self, live: &[ShotKey]) {
        let records = self.fields.end(|shot| live.contains(&shot));
        if records.is_empty() {
            return;
        }
        for (update, delivery) in records {
            self.push(Record::new(update, Delivery::Field(delivery)));
        }
        self.remove_stale();
    }

    fn queue_projectiles(
        &mut self,
        id: BodyId,
        deliveries: Vec<ProjectileDelivery>,
    ) -> io::Result<()> {
        if deliveries.is_empty() {
            return Ok(());
        }
        for delivery in deliveries {
            let update = delivery.update().map_err(invalid)?;
            let delivery = match delivery {
                ProjectileDelivery::Confirm { token, .. } => {
                    self.projectile_destroys.remove(&update.entity);
                    Delivery::ProjectileConfirm { id, token }
                }
                ProjectileDelivery::Destroy { token, .. } => {
                    self.projectile_destroys.insert(update.entity, (id, token));
                    Delivery::ProjectileDestroy { id, token }
                }
            };
            self.push(Record::new(update, delivery));
        }
        self.remove_stale();
        Ok(())
    }

    /// One unit per physics pose, unposed VM frame, pre-body command, or queued game message.
    /// A fresh frame is committed only after its final pose has completed.
    /// `combat`: the room's, whose history the body's searches that rewind
    /// see the bodies by (none yet: they can't tell).
    pub fn advance_input(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        quanta: u32,
        budget: usize,
        combat: Option<&Combat>,
    ) -> io::Result<(usize, bool)> {
        let dt = f64::from(quanta) / 1_000_000.0;
        let rewind = combat.map(|combat| combat.rewind(scene, quanta));
        let mut remaining = budget;
        while remaining != 0 {
            let Some(work) = self.input.work.pop_front() else {
                break;
            };
            match work {
                InputWork::Message {
                    message,
                    tick,
                    received,
                } => {
                    let _ = self.game_message(scene, viewer, tick, received, quanta, &message);
                    remaining -= 1;
                }
                InputWork::Skin {
                    hero,
                    tick,
                    received,
                } => {
                    let _ = self.apply_skin(scene, viewer, hero, tick, received, quanta);
                    remaining -= 1;
                }
                InputWork::Command {
                    command,
                    mut pending,
                    guessed,
                } => {
                    let (used, complete) = self.advance_command(
                        scene,
                        (command, guessed),
                        &mut pending,
                        dt,
                        remaining,
                        rewind.as_ref(),
                    )?;
                    remaining -= used;
                    if !complete {
                        self.input.work.push_front(InputWork::Command {
                            command,
                            pending,
                            guessed,
                        });
                        break;
                    }
                    self.input.processed = Some(command.frame);
                }
                InputWork::Leave => return Ok((budget - remaining + 1, true)),
            }
        }
        Ok((budget - remaining, false))
    }

    /// `command` and whether the server guessed its input
    /// ([`InputWork::Command`]).
    fn advance_command(
        &mut self,
        scene: &PreparedScene,
        (command, guessed): (Command, bool),
        pending: &mut Option<PendingCommand>,
        dt: f64,
        budget: usize,
        rewind: Option<&TargetRewind<'_>>,
    ) -> io::Result<(usize, bool)> {
        if self.output_birth_pending() {
            return Ok((0, false));
        }
        let Some(mover) = &mut self.mover else {
            return Ok((1, true));
        };
        // match.py `Player.take_commands`: a dead body lies where it fell; its
        // script still takes each command, from the command's own frame.
        let dead = self.death.is_some();
        let pending = pending.get_or_insert_with(|| {
            if dead {
                let gap = self
                    .body_script
                    .as_ref()
                    .map_or_else(ScriptGap::default, |script| {
                        ScriptGap::before(script.frame, command.frame)
                    });
                PendingCommand {
                    poses: kinematics_poses(None, command),
                    gap,
                }
            } else {
                PendingCommand::new(mover.pending_poses(command), self.body_script.as_ref())
            }
        });
        let mut used = 0;
        let mut failed = None;
        let script = &mut self.body_script;
        let shots = &mut self.shots;
        if let Some(script) = script {
            for (frame, step) in pending.gap.by_ref().take(budget) {
                used += 1;
                let held = script.input.map_or(
                    Command {
                        frame,
                        ..Command::default()
                    },
                    |input| repeated(input, frame),
                );
                if let Err(error) = script.advance(mover, held, step, rewind) {
                    mover.track(frame, &MovementModifiers::default());
                    pending.gap = ScriptGap::default();
                    failed = Some(error.to_string());
                    break;
                }
            }
        }
        if dead {
            used += mover
                .step_pending_with(&mut pending.poses, budget - used, |mover, command| {
                    if let Some(script) = script.as_mut().filter(|_| failed.is_none()) {
                        match script.advance(mover, command, BodyStep::Posed, rewind) {
                            Ok(hits) => shots.extend(hits),
                            Err(error) => failed = Some(error.to_string()),
                        }
                    }
                    Ok(())
                })
                .map_err(invalid)?;
            if let Some(error) = failed {
                self.drop_failed_script(&error);
            }
            return Ok((used, pending.poses.len() == 0));
        }
        // The bodies this command meets: those that block every command,
        // and the bots his client had drawn when it made this one.
        let meeting = self.blockers_from.partition_point(|from| {
            from.is_none_or(|from| (command.frame.wrapping_sub(from) as i32) > 0)
        });
        let peers = &self.blockers[..meeting];
        mover.set_peers(peers);
        let rays = scene.movement_index();
        let quanta = (dt * 1_000_000.0).round() as u32;
        // A jump or a landing cancels another's knock ([`KnockCredit`]).
        let knocks = &mut self.knocks;
        let paused = std::cell::Cell::new(false);
        let newest = command.frame;
        let mut each = |mover: &mut Mover,
                        command: Command|
         -> Result<(), lucy_physics::contact::hull::HullContactError> {
            // The idle-animated and path-following placeables where this
            // client had them as it predicted the command.
            scene.pose_moving_for(&command, quanta);
            tracing::debug!(
                target: "lucy::pose",
                frame = command.frame,
                forward = command.forward,
                right = command.right,
                yaw = command.yaw,
                pitch = command.pitch,
                buttons = format_args!("{:#x}", command.buttons),
                extra = command.extra,
                subframe = command.subframe(),
                "command"
            );
            let Some(script) = script.as_mut().filter(|_| failed.is_none()) else {
                mover.step_pose_to(rays, command, dt, None)?;
                knocks.posed(mover.landed(), mover.jumped());
                return Ok(());
            };
            let advanced = script.pose(mover, rays, command, dt, rewind)?;
            knocks.posed(mover.landed(), mover.jumped());
            match advanced {
                Ok(hits) => {
                    shots.extend(hits);
                    paused.set(script.output_birth);
                    let capsule = mover.capsule();
                    if peers.iter().any(|&peer| touching(capsule, peer)) {
                        script.external_motion(command.frame);
                    }
                    // A frame before the newest is one his commands
                    // skipped, posed on his last input held.
                    if guessed || command.frame != newest {
                        script.ran_guessed_input(command.frame);
                    }
                }
                Err(error) => {
                    mover.track(command.frame, &MovementModifiers::default());
                    failed = Some(error.to_string());
                }
            }
            Ok(())
        };
        let mut stepped = Ok(0);
        while let Ok(count) = stepped
            && used + count < budget
            && pending.poses.len() != 0
            && !paused.get()
        {
            stepped = mover
                .step_pending_with(&mut pending.poses, 1, &mut each)
                .map(|one| count + one);
        }
        if let Some(error) = failed {
            self.drop_failed_script(&error);
        }
        used += stepped.map_err(invalid)?;
        Ok((used, pending.poses.len() == 0))
    }

    /// The next id of the player's body ring that neither this client nor
    /// any other client of the room still references (match.py
    /// `_next_body_id`).
    fn next_body(&self, now: Duration) -> Option<u32> {
        let suffix = self.body.map_or(0, |body| body.id.entity & 0xff);
        (0..255)
            .map(|offset| self.owner | ((suffix + offset) % 255 + 1))
            .find(|&entity| {
                !self.retained_elsewhere.contains(&entity)
                    && self.bodies.get(&entity).is_none_or(
                        |(_, lifetime)| matches!(lifetime, Lifetime::ReusableAt(at) if now >= *at),
                    )
            })
    }

    /// The bodies of this player's ring that other clients of the room still
    /// reference; [`Self::retained_bodies`] of their worlds.
    pub fn retain_elsewhere(&mut self, bodies: impl IntoIterator<Item = u32>) {
        self.retained_elsewhere.clear();
        self.retained_elsewhere.extend(bodies);
    }

    /// A new body for the player (match.py `switch_hero`). A pick closes
    /// hero select with a full controller frame (unless the heroes are still
    /// assembling). A body placed at the spawn point (not a pick of a living
    /// body, which changes the hero where he stands) turns the view to the
    /// spawn's facing with 25008 after its possession
    /// ([`Self::take_spawn_view`]).
    #[allow(clippy::too_many_arguments)]
    fn switch(
        &mut self,
        scene: &PreparedScene,
        viewer: &PlayerAppearance<'_>,
        tick: u32,
        quanta: u32,
        entity: u32,
        selection: (&Hero, SkinTheme),
        pick: bool,
    ) -> io::Result<()> {
        let (hero, skin) = selection;
        // A pick of a living body changes the hero where he stands, facing
        // the same way (no teleport: hero change in the spawn room); a
        // respawn or a first pick starts at the spawn point.
        let here = self
            .mover
            .as_ref()
            .filter(|_| pick && self.body.is_some() && self.death.is_none())
            .map(Mover::pose);
        let mover = match (here, self.placement) {
            (Some(here), _) => {
                scene.player_mover_at(hero.body, viewer.team, here.position, here.yaw)?
            }
            (None, Some((position, yaw))) => {
                scene.player_mover_at(hero.body, viewer.team, position, yaw)?
            }
            (None, None) => {
                scene.player_spawn_mover(hero.body, viewer.team, viewer.spawn, viewer.room)?
            }
        };
        let movement = mover.pose();
        let pose = owner_pose(mover.record());
        let generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("player body lifetime exhausted"))?;
        let id = BodyId { entity, generation };
        let team_bit = player_team_bit(scene.map(), viewer.team)?;
        // A new body is alive; preserve exactly the word its create carries.
        let body_filter = body_filter(BodyRole::Hero, team_bit, false);
        let body = Body {
            id,
            hero: hero.guid,
            definition: hero.body,
            birth: Birth::Spawn,
            hero_resource: Some(hero.guid),
            filter: body_filter,
            skin,
            team_bit,
        };
        let start_frame = self.input.processed.unwrap_or(tick);
        let wheel = viewer.card.wheel.get(&hero.guid).copied();
        let mut script = scene
            .owner_body_runtime(
                hero,
                OwnerBodySpawn {
                    slot: u8::try_from(viewer.slot).map_err(invalid)?,
                    controller: self.owner,
                    entity,
                    body_filter,
                    frame: start_frame,
                    pose: movement,
                    quanta,
                    mode_random: scene.mode_random(),
                    ai: self.ai_control(scene.graphs(), hero.guid),
                    respawn_held: self.mode_held.contains(&RESPAWN_MESSAGE),
                },
            )
            .ok()
            .flatten()
            .and_then(|mut runtime| {
                runtime.set_target_candidates(&self.target_candidates);
                if let Some(wheel) = &wheel {
                    runtime.set_cosmetics(scene.graphs().wheel_cosmetics(wheel));
                }
                runtime.set_pickups(&self.pickups);
                runtime.set_map_variables(&self.map_variables).ok()?;
                // The body starts with the defaults; what the client sent
                // replaces them.
                let settings: Variables =
                    hero_setting_variables(&self.hero_settings, hero.guid).collect();
                if settings
                    != hero_setting_variables(&HeroSettings::default(), hero.guid)
                        .collect::<Variables>()
                {
                    runtime.set_entity_variables(&settings).ok()?;
                }
                Some(runtime)
            })
            .and_then(|runtime| {
                let team = if scene.map().free_for_all {
                    crate::instance::FREE_FOR_ALL_TEAM
                } else {
                    viewer.team
                };
                BodyScript::new(body, start_frame, runtime, self.owner, i64::from(team)).ok()
            });
        // The tags its states took as it started go in its create, as the
        // other clients' creates of it carry them (`Others::ensure_body`).
        let tags = script
            .as_mut()
            .and_then(|script| script.runtime.take_target_tags_update());
        let create = body_create(
            BodyCreate {
                entity,
                hero,
                definition: hero.body,
                birth: body.birth,
                hero_resource: body.hero_resource,
                filter: body_filter,
                position: pose.position,
                yaw: pose.yaw,
                skin,
                health: script
                    .as_ref()
                    .and_then(|script| script.runtime.vitals())
                    .map(Vitals::component),
                tags: tags.clone(),
            },
            BodyView::Owner {
                pose: Some(pose),
                leases: script
                    .as_ref()
                    .and_then(|script| script.runtime.projectile_leases())
                    .map_or(&[], ProjectileLeases::blocks),
            },
            scene.pools(),
        );
        let possession = Possession {
            bodies: lucy_script::expr::BodyPossession::same(Some(entity)),
            hero: hero.guid,
            skin: (skin.guid != 0).then_some(skin.guid),
            wheel,
        };
        let placed = here.is_none() && !self.headless;

        self.generation = generation;
        self.bodies.insert(entity, (generation, Lifetime::Live));
        self.created.remove(&entity);
        // The hero he had picked: Echo's copy is a body of another one.
        let old_hero = self.selected_hero();
        self.retire_retained();
        let old = self.body.replace(body);
        self.shield.0 = false;
        self.cancel_body_script();
        self.body_script = script;
        self.possess_own(entity);
        if let Some(tags) = tags {
            self.tag_revision += 1;
            self.body_tags = Some((id, self.tag_revision, tags));
        }
        // `01C7` rid32 sets #1928e on `002D.025` {`0029`}: unless that
        // identifier is `018D`, `0016` or `0018`, the body's `01CA` says
        // elimination lines and `0215` may count kill streaks. Retail's
        // server sends it (no graph does but `1225`); the identifier is its
        // `STU_ABB6C23E`, whose client evaluator writes 0, and 0 here
        // (assumption: the server's game identifier is none of the three).
        // A body made in overtime reads it from the start.
        let overtime = self.overtime;
        let failure = self.body_script.as_mut().and_then(|script| {
            overtime
                .then(|| script.runtime.set_mode_overtime(true))
                .transpose()
                .and_then(|_| {
                    script.runtime.receive_message(
                        0,
                        GAME_IDENTIFIER,
                        Variables::from([(0x29, ScriptValue::Asset(0))]),
                    )
                })
                .err()
        });
        if let Some(error) = failure {
            self.drop_failed_script(&error.to_string());
        }
        self.mover = Some(mover);
        self.teleported = None;
        self.bound = None;
        // combat.py `retire_player_body`: the old body's death and pools go
        // with it.
        self.death = None;
        self.plain_vitals = None;
        self.respawn_hero = None;
        self.spawn_room = None;
        self.spawn_view = placed.then_some((id, movement.yaw));
        if let Some(controller) = &mut self.controller_script {
            controller.possessed(
                lucy_script::expr::BodyPossession::same(Some(entity)),
                hero.guid,
            );
        }
        // A switch from one hero to another, not the first pick: `037F.025`
        // to the player's controller script, whose `0C90` rid220 keeps it
        // for the chat line (`crate::notices`). Other clients take it from
        // this player's view.
        if let Some(old) = old_hero.filter(|&old| old != hero.guid) {
            self.heroes_left.push(old);
            let kept = self
                .controller_script
                .as_mut()
                .map(|controller| controller.hero_switched(tick, old, hero.guid, self.owner));
            match kept {
                Some(Ok(Some(kept))) => {
                    self.switches += 1;
                    let switch = Switch {
                        kept,
                        serial: self.switches,
                    };
                    self.switch = Some(switch);
                    if scene.switch_notices() && self.controller.latest_data() != 0 {
                        self.notices.waiting.push_back(switch);
                    }
                }
                Some(Err(error)) => {
                    eprintln!("controller script of {:08X} stopped ({error})", self.owner);
                    self.controller_script = None;
                }
                Some(Ok(None)) | None => {}
            }
        }
        // [INFERENCE] Retail's native StateHero is server-only; after a
        // committed first possession or hero change, hold its `06E4`
        // notification through the existing statescript message path.
        // A same-hero respawn keeps that send (and the picked state).
        if old_hero != Some(hero.guid)
            && let Some(controller) = &mut self.controller_script
            && let Err(error) = controller.hero_ready(tick)
        {
            eprintln!("controller script of {:08X} stopped ({error})", self.owner);
            self.controller_script = None;
        }
        self.push(Record::new(create, Delivery::CreateBody(id)));
        self.push(Record::new(
            EntityUpdate {
                entity: self.owner,
                operation: Some(Operation::Update(possession.components())),
                ..EntityUpdate::default()
            },
            Delivery::Possession(id),
        ));
        if let Some(old) = old {
            self.retire_body(old.id);
        }
        // A pick's frame names the new hero (#940e); `288B` closes the
        // screen a frame later, once the body lives (st95), in a frame of
        // its own ([`Self::send_hero_select`]).
        if pick {
            self.queue_controller(scene, tick, None)?;
        }
        tracing::debug!(
            target: "lucy::join",
            tick,
            body = format_args!("{entity:08X}"),
            hero = format_args!("{:016X}", hero.guid),
            pick,
            "body switch queued"
        );
        self.remove_stale();
        Ok(())
    }

    fn retire_body(&mut self, id: BodyId) {
        self.created.remove(&id.entity);
        self.health_updates.remove(&id.entity);
        self.tag_updates.remove(&id.entity);
        self.bodies
            .insert(id.entity, (id.generation, Lifetime::Retiring));
        self.push(Record::new(
            EntityUpdate {
                entity: id.entity,
                operation: Some(Operation::Destroy),
                ..EntityUpdate::default()
            },
            Delivery::DestroyBody(id),
        ));
    }

    /// A full controller frame projected from the controller script
    /// (`crate::controller`), with a hero switch notice's variables when
    /// `notice` is given: a separate event, even when the menu is already
    /// closed. Nothing without a script; a frame the projection can't write
    /// (a gap the script met, in a debug build) is reported and not sent.
    fn queue_controller(
        &mut self,
        scene: &PreparedScene,
        tick: u32,
        notice: Option<HeroSwitch>,
    ) -> io::Result<()> {
        self.advance_controller(tick);
        let Some((shown, input)) = self.select_input(scene.controller().practice()) else {
            return Ok(());
        };
        if self.controller.data_in_flight() && self.controller.base().is_none() {
            return Ok(());
        }
        let command_frame = self.command_ack(tick);
        let Some(script) = &self.controller_script else {
            return Ok(());
        };
        self.select_shown = Some(shown);
        let controller = scene.controller();
        let kept = &mut self.controller_kept;
        let projections = controller
            .controller_projection(script, input, kept)
            .and_then(|plain| {
                let noticed = notice
                    .map(|notice| {
                        controller.controller_projection(
                            script,
                            ControllerFrame {
                                notice: Some(notice),
                                ..input
                            },
                            kept,
                        )
                    })
                    .transpose()?;
                Ok((plain, noticed))
            });
        let chunk = projections.and_then(|(plain, noticed)| {
            let chunk = controller.queue_controller(
                script,
                noticed.as_ref().unwrap_or(&plain),
                &mut self.controller,
                command_frame,
            )?;
            self.controller_sent = Some(plain);
            Ok(chunk)
        });
        let chunk = match chunk {
            Ok(Some(chunk)) => chunk,
            Ok(None) => return Ok(()),
            Err(error) => {
                eprintln!("controller frame of {:08X} not sent ({error})", self.owner);
                return Ok(());
            }
        };
        tracing::debug!(
            target: "lucy::join",
            tick,
            last = chunk.last,
            open = shown.open,
            pick = format_args!("{:016X}", shown.pick.unwrap_or_default()),
            hero = format_args!("{:016X}", shown.hero.unwrap_or_default()),
            notice = notice.is_some(),
            "controller frame queued"
        );
        let close = shown.hero.is_some() && !shown.open && notice.is_none();
        self.push(Record::script(chunk, close));
        self.remove_stale();
        Ok(())
    }

    fn actor_movements(&self) -> impl Iterator<Item = EntityUpdate> + '_ {
        self.spawned_movement
            .iter()
            .filter(|(entity, _)| self.created.contains(entity))
            .map(|&(entity, movement)| EntityUpdate {
                entity,
                movement: Some(movement),
                ..EntityUpdate::default()
            })
    }

    /// The movement records of this send frame: every other player's body
    /// from the frame after its create (match.py `remote_movements`), then
    /// the training bots once their creates had time to arrive, then each
    /// placeable its track placed (a payload, a lift) once its create went:
    /// the client's mover (component 28) takes channel-3 movement records
    /// for it as for a bot and keeps the last one (refs `Payloads.md`
    /// "ModeGraph5 payload position", checked in the game). Every tick, as
    /// the bots': a lost record costs nothing.
    pub fn movement(&self, scene: &PreparedScene, tick: u32) -> Vec<EntityUpdate> {
        let mut records = self.others.movements().to_vec();
        records.extend(self.actor_movements());
        records.extend(self.retained_movements(scene, tick));
        if self
            .started
            .is_some_and(|started| tick.saturating_sub(started) >= BOT_RECORD_DELAY)
        {
            records.extend(
                scene
                    .bots()
                    .iter()
                    .filter(|bot| self.created.contains(&bot.entity))
                    .map(|bot| EntityUpdate {
                        entity: bot.entity,
                        movement: Some(bot.movement(tick)),
                        ..EntityUpdate::default()
                    }),
            );
        }
        if let Some(world) = scene.placed_scripts().world() {
            records.extend(scene.server_placeables().iter().filter_map(|placed| {
                let native = world.entity(placed.entity())?;
                native.track_distance()?;
                let place = placed.state_now(Some(native))?;
                self.created
                    .contains(&placed.entity())
                    .then(|| EntityUpdate {
                        entity: placed.entity(),
                        movement: Some(place.movement()),
                        ..EntityUpdate::default()
                    })
            }));
        }
        records
    }
}

fn command_prefix(
    anchor: Option<u32>,
    tick: u32,
    commands: &[Command],
) -> (Vec<Command>, Option<u32>) {
    // Classify the lease boundary independently of the resource window so a
    // fresh unencodable frame still closes its old link.
    let (mut fresh, boundary) = CommandQueue::new().before_limit(commands, MAX_LEASE_FRAME, anchor);
    let limit = tick.saturating_add(MAX_INPUT_LEAD);
    fresh.truncate(fresh.partition_point(|command| command.frame <= limit));
    (fresh, boundary)
}

/// A body's own pools when no script keeps them (combat.py `vitals_of`:
/// `pools.body_pools`).
fn hero_vitals(scene: &PreparedScene, hero: u64) -> Vitals {
    scene
        .pools()
        .hero_pools(hero)
        .unwrap_or(FALLBACK_POOLS)
        .vitals()
}

/// Hand a body's new Blinks, recorders, rewinds and velocity actions to its
/// mover; they run from the next pose on (`lucy_physics::mover::motion`,
/// [`Mover::act_on_velocity`]). Players', AI heroes' and training bots'
/// bodies alike ([`crate::bots::Bot::start_motions`]).
pub(crate) fn start_motions(mover: &mut Mover, motions: Vec<Motion>, dt: f64) {
    for motion in motions {
        match motion {
            Motion::Blink {
                key,
                start_frame,
                config,
            } => mover.blink(key, start_frame, config),
            Motion::Record { key, config } => mover.start_recording(key, config, dt),
            Motion::EndRecord { key } => mover.end_recording(key),
            Motion::Rewind { key, config } => mover.rewind(key, config, dt),
            Motion::EndRewind { seconds } => mover.end_rewind(seconds),
            Motion::Velocity(element) => mover.act_on_velocity(element),
            Motion::Teleport { position, yaw } => mover.teleport(position, yaw),
        }
    }
}

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// A 21616 parameter as the VM's value: an array of one value is that
/// value ([`WorldDelivery::instance_message`]).
fn parameter_value(value: ParameterValue) -> ScriptValue {
    match value {
        ParameterValue::Null => ScriptValue::Null,
        ParameterValue::Bool(flag) => ScriptValue::Bool(flag),
        ParameterValue::Integer(number) => ScriptValue::Integer(number),
        ParameterValue::Float(number) => ScriptValue::Float(f64::from(number)),
        ParameterValue::Asset(guid) => ScriptValue::Asset(guid),
        ParameterValue::Vector([x, y, z]) => {
            ScriptValue::Vector([f64::from(x), f64::from(y), f64::from(z)])
        }
        ParameterValue::Entity(entity) => ScriptValue::Entity(entity),
        ParameterValue::Array(mut items) if items.len() == 1 => {
            parameter_value(items.pop().expect("one item"))
        }
        ParameterValue::Array(items) => {
            ScriptValue::Array(items.into_iter().map(parameter_value).collect())
        }
    }
}

mod possession;
use possession::{Possessions, StoredBody, script_among};
mod parts;
#[cfg(test)]
mod tests;
