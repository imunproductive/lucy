//! One body's live gameplay pose on the command-frame clock.
//!
//! The native chain per command frame (`LiveHeroPose.md`, `LiveHeroPoseInputs.md`):
//! the body's StateAnim plays/ends admit or end requests in its six request
//! lists (`BD5810`/`BD6BB0`); `ACB6A0` ticks the lists, rebuilds the selected
//! rows and runs the Biped3P updater (`B237E0`: movement/turn, locomotion
//! callback, air trajectory `B1E7F0` and ground `B1DA00` over the scene); the
//! gameplay publication (`ADE1F0`) resolves every compiled parameter with
//! native precedence (`B1B570`/`B1B740`), evaluates the set's default program
//! ([`super::eval`]) and publishes the composed rows into the one model store
//! (`B18220`, [`super::frames::FramePool`]), which hit queries, hardpoints and
//! actor attachments read.

use std::{collections::BTreeMap, sync::Arc};

use lucy_physics::contact::world::{ContactWorld, SceneCast, SceneFilter};
use lucy_script::expr::ModelFrames;

use super::{
    angles,
    biped::{
        self, Biped, BipedConfig, BipedError, ChannelMetadata, EmittedSample, FrameSelector,
        LocomotionCommand, LocomotionEvaluation, MovementInput, NativeAngles, ParameterView,
        SelectedRequest, SelectedRequests, UpdateInput, WorldProduced, WorldProducer,
    },
    eval::{EvalError, Evaluator, History, Inputs, NativeSwitches, Op, RenderRules},
    frames::{FramePool, PoseKey},
    hit::{HitPose, HitRig},
    requests::{
        self, AliasKind, RequestBank, RequestInputs, RequestResources, ResolvedAlias,
        ResolvedMetadata, StateAnimActivation, StateAnimParams, StateAnimPlayback,
    },
    source::{AliasProgram, Catalog, Set},
    terrain::{self, AirConfig, AirPrediction, GroundConfig, GroundSample, SceneHit, SceneQueries},
};

/// The pose pack under the game data's `data/`.
pub const PACK: &str = "game_model_pose_174.json.gz";

/// The client's process-wide pose switches, as the 104319 client holds them
/// in a match (read from the running game, `LiveHeroPoseIntegration.md`).
pub const NATIVE_SWITCHES: NativeSwitches = NativeSwitches {
    direction_ik: true,
    inherit_scale: true,
    trig: super::math::NativeTrig::Fma3,
    common_child_limit: 0xFFFF,
};

/// Native command-frame quantum (`qword_7FF78BC26B30`, 16000 µs on disk).
pub const TICK_QUANTUM_US: u64 = 16_000;

/// The pose catalog's per-set data the runtime reads every frame.
pub struct PoseSet {
    pub set: Arc<Set>,
    /// Its `9260236F` updater's inputs; another updater class (`7E3B5755`
    /// and the rest) has no server runtime yet.
    pub biped: Result<BipedConfig, PoseUnavailable>,
    /// Each compiled program's named float channels as `B1F230` reads them.
    pub channels: Box<[Box<[ChannelMetadata]>]>,
}

/// The loaded pose pack (`data/game_model_pose_174.json.gz`).
pub struct PoseCatalog {
    pub catalog: Catalog,
    sets: BTreeMap<u64, Arc<PoseSet>>,
}

impl PoseCatalog {
    pub fn load(path: impl AsRef<std::path::Path>) -> std::io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let reader = std::io::BufReader::new(flate2::read::GzDecoder::new(file));
        let catalog = Catalog::read(reader).map_err(std::io::Error::other)?;
        let mut sets = BTreeMap::new();
        for (&guid, set) in &catalog.sets {
            let Some(compiled) = set.compiled.as_ref() else {
                continue;
            };
            let biped = match set.biped() {
                Ok(Some(biped)) => Ok(biped),
                Ok(None) => Err(PoseUnavailable::NoUpdater),
                Err(error) => Err(PoseUnavailable::Updater(error.to_string())),
            };
            let channels = compiled
                .programs
                .iter()
                .map(|program| {
                    program
                        .float_values
                        .iter()
                        .map(|&(channel, value)| ChannelMetadata { channel, value })
                        .collect()
                })
                .collect();
            sets.insert(
                guid,
                Arc::new(PoseSet {
                    set: Arc::clone(set),
                    biped,
                    channels,
                }),
            );
        }
        Ok(Self { catalog, sets })
    }

    /// The compiled set a body definition's model binds, if it has one.
    pub fn body(&self, body: u64) -> Option<Arc<PoseSet>> {
        let binding = self.catalog.bindings.get(&body)?;
        self.sets.get(&binding.set).cloned()
    }
}

/// The scene's air and ground casts (`AA65110` with the terrain packet) on the
/// canonical query world. Entity-owned proxies are admitted as the static
/// world is (loose end: their owners' include words).
struct Scene<'a>(&'a ContactWorld);

impl SceneQueries for Scene<'_> {
    type Error = std::io::Error;

    fn cast(&mut self, query: &terrain::SceneCast) -> Result<Option<SceneHit>, Self::Error> {
        let hit = self
            .0
            .scene_cast(SceneCast {
                start: [query.start[0], query.start[1], query.start[2]],
                end: [query.end[0], query.end[1], query.end[2]],
                radius: query.shape.radius,
                filter: SceneFilter::TERRAIN,
                hit_initial_overlap: false,
            })
            .map_err(|error| std::io::Error::other(format!("terrain cast: {error:?}")))?;
        Ok(hit.map(|hit| SceneHit {
            position: [hit.point[0], hit.point[1], hit.point[2], 0.0],
            normal: [hit.normal[0], hit.normal[1], hit.normal[2], 0.0],
            entity: 0,
            fraction: hit.fraction,
            shape_index: hit.triangle.map_or(0, |triangle| triangle as i32),
            subshape: -1,
            native_properties: hit.properties,
        }))
    }
}

/// `B410A04`/`B411A48`/`A75AFC0`.
struct Angles;

impl NativeAngles for Angles {
    fn atan2(&mut self, y: f32, x: f32) -> Result<f32, BipedError> {
        angles::atan2(y, x).map_err(|_| BipedError::NativeMathUnavailable)
    }
    fn atan(&mut self, x: f32) -> Result<f32, BipedError> {
        angles::atan(x).map_err(|_| BipedError::NativeMathUnavailable)
    }
    fn normalize(&mut self, angle: f32) -> Result<f32, BipedError> {
        angles::normalize(angle).map_err(|_| BipedError::NativeMathUnavailable)
    }
}

/// The request bank's resource hooks. No metadata of the installed hero
/// requests names resources (their rows are empty); a request that does
/// is refused before admission ([`BodyPose::play`]).
struct NoResources;

impl RequestResources for NoResources {
    fn retain(&mut self, _resource: u64) {}
    fn release_alias(&mut self, _alias: u64) -> bool {
        false
    }
}

/// The air/ground producer state and the scene they cast into.
struct World<'a> {
    air: &'a mut AirPrediction,
    ground: &'a mut GroundSample,
    scene: Option<&'a ContactWorld>,
    movement: terrain::MovementInput,
    translation: [f32; 4],
    failure: Option<std::io::Error>,
}

impl WorldProducer for World<'_> {
    fn update_air_then_ground(
        &mut self,
        input: &UpdateInput<'_>,
        _view: ParameterView<'_>,
        air: Option<biped::AirParameters>,
        ground: Option<biped::GroundParameters>,
        facts: biped::AirUpdateFacts,
    ) -> Result<WorldProduced, BipedError> {
        let air_config = air.map_or(AirConfig::NATIVE_DEFAULT, |air| {
            AirConfig::authored(
                air.velocity_error,
                air.position_error,
                air.vertical_error,
                air.planar_error,
            )
        });
        let ground_config = ground.map_or(GroundConfig::DISABLED, |ground| {
            GroundConfig::authored(
                ground.radius,
                ground.lower,
                ground.upper,
                ground.add_request_translation,
                ground.retain_on_miss,
                ground.blend,
                ground.rate,
            )
        });
        let facts = terrain::AirUpdateFacts {
            previous_flags: facts.previous_flags,
            previous_vertical_velocity: facts.previous_vertical_velocity,
            reset_on_category: facts.reset_on_category,
            reset_on_vertical_transition: air.is_some_and(|air| air.reset_on_category),
            reset_on_previous_flag_10: air.is_some_and(|air| air.reset_on_flag),
            selected_request_translation: self.translation,
            air_config,
            ground_config,
        };
        let mut scene = self.scene.map(Scene);
        let has_air = match self
            .air
            .update(self.movement, &facts, input.dt, scene.as_mut())
        {
            Ok(has) => has,
            Err(error) => {
                self.failure = Some(error);
                return Err(BipedError::WorldProducerUnavailable);
            }
        };
        if let Err(error) = self.ground.update(
            self.movement,
            self.translation,
            ground_config,
            scene.as_mut(),
        ) {
            self.failure = Some(error);
            return Err(BipedError::WorldProducerUnavailable);
        }
        Ok(WorldProduced {
            has_air_prediction: has_air,
            air_phase: self.air.phase,
            ground_normal: self.ground.normal,
            ground_height: self.ground.height,
        })
    }
}

/// The `B1E500` callback: the default program emitted with this update's
/// frame and rows, reduced to its sample metadata and mode1 blends.
struct Locomotion<'a> {
    pose: &'a PoseSet,
    evaluator: &'a mut Evaluator,
    cells: &'a mut Vec<Option<u64>>,
    rows: &'a RequestInputs,
    aux: &'a AuxRows,
    catalog: &'a Catalog,
    switches: NativeSwitches,
    commands: Vec<LocomotionCommand<'a>>,
    failure: Option<EvalError>,
}

impl<'a> LocomotionEvaluation for Locomotion<'a> {
    fn evaluate<'b>(
        &'b mut self,
        view: ParameterView<'_>,
        _requests: Option<&SelectedRequests>,
    ) -> Result<&'b [LocomotionCommand<'b>], BipedError> {
        let pose: &'a PoseSet = self.pose;
        let compiled = pose
            .set
            .compiled
            .as_ref()
            .ok_or(BipedError::LocomotionEvaluationUnavailable)?;
        resolve(
            self.cells,
            &compiled.parameters,
            |key, out| view.lookup(key, out),
            self.rows,
            self.aux,
        );
        let inputs = Inputs {
            parameters: self.cells,
            catalog: self.catalog,
            history: None,
        };
        let ops = match self.evaluator.emit(&pose.set, &inputs, self.switches) {
            Ok(ops) => ops,
            Err(error) => {
                self.failure = Some(error);
                return Err(BipedError::LocomotionEvaluationUnavailable);
            }
        };
        self.commands.clear();
        for op in ops {
            self.commands.push(match *op {
                Op::Sample {
                    program: Some(program),
                    animation,
                    ..
                } if animation != 0 => {
                    let row = &compiled.programs[program].animations[usize::from(animation) - 1];
                    LocomotionCommand::Sample(EmittedSample {
                        channel: row.resource,
                        duration: row.duration,
                        metadata: &pose.channels[program],
                    })
                }
                Op::Pop(pop) if pop.mode == 1 => LocomotionCommand::BlendModeOne(pop.alpha),
                _ => LocomotionCommand::Other,
            });
        }
        Ok(&self.commands)
    }
}

/// The request table cells `B1CD30` reads besides the six rows
/// (request-set +192..+246): auxiliary categories, translation, scalar
/// +240 and flags +244..+246.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AuxRows {
    pub categories: [u64; 3],
    pub translation: [f32; 3],
    pub scalar_306: f32,
    pub flag_244: bool,
    pub flag_245: bool,
    pub flag_246: bool,
}

/// `B1CD30`'s answers beyond the six rows.
fn aux_lookup(aux: &AuxRows, key: u32, out: &mut u64) -> bool {
    let float = |out: &mut u64, value: f32| {
        *out = (*out & 0xffff_ffff_0000_0000) | u64::from(value.to_bits());
    };
    match key {
        228 => *out = aux.categories[0],
        229 => *out = aux.categories[1],
        1411 => *out = aux.categories[2],
        306 => float(out, aux.scalar_306),
        585 => float(out, if aux.flag_244 { 1.0 } else { 0.0 }),
        1681 => float(out, aux.translation[0]),
        1682 => float(out, aux.translation[1]),
        1683 => float(out, aux.translation[2]),
        _ => return false,
    }
    true
}

/// `B1B570`: every compiled declaration through `B1B740`'s precedence: no
/// explicit overrides (the server sets none), the updater's lookup, the
/// request table, no non-explicit overrides. A cell nothing answers keeps
/// the value written so far (initially 0), as natively; key 18 writes and
/// returns false.
fn resolve(
    cells: &mut Vec<Option<u64>>,
    declarations: &[u32],
    mut updater: impl FnMut(u32, &mut u64) -> bool,
    rows: &RequestInputs,
    aux: &AuxRows,
) {
    cells.clear();
    for &declaration in declarations {
        let key = declaration & 0x7FFF_FFFF;
        let mut cell = 0_u64;
        if !updater(key, &mut cell) {
            if let Some(bits) = rows.parameter_bits(key) {
                // B1CD30 writes four bytes for its float rows.
                let float_row = matches!(key, 46 | 47 | 102 | 146 | 448 | 510)
                    || (1427..=1432).contains(&key)
                    || (1821..=1826).contains(&key);
                cell = if float_row {
                    (cell & 0xffff_ffff_0000_0000) | bits
                } else {
                    bits
                };
            } else {
                aux_lookup(aux, key, &mut cell);
            }
        }
        cells.push(Some(if declaration & 0x8000_0000 != 0 {
            cell & 0xffff_ffff
        } else {
            cell
        }));
    }
}

/// What one command frame gives the pose.
pub struct PoseTick<'a> {
    pub frame: u32,
    pub movement: MovementInput,
    pub terrain: terrain::MovementInput,
    pub scene: Option<&'a ContactWorld>,
    pub events: &'a [lucy_script::vm::AnimationEvent],
    /// The three animation categories the body's graphs hold for native
    /// code ([`CATEGORY_VARIABLES`]), this command frame.
    pub categories: [u64; 3],
}

/// The entity variables whose categories model component 39 takes into its
/// three auxiliary category cells (comp39 +2080/+2088/+2096): `B26A00` reads
/// the ForCode identifiers `04CA`, `04F9` and `19A9` (graph `004B` registers
/// `#1226e`, `#1273e`, `#6569e` under them) through `AC90F0` slots 0..2, and
/// `B1CD30` answers them as keys 228, 229 and 1411. Graphs hold a pose there
/// through a state (Brigitte's raised barrier: `0EE3` `#1273` = `00CA`).
pub const CATEGORY_VARIABLES: [u32; 3] = [1226, 1273, 6569];

/// One body's pose runtime.
pub struct BodyPose {
    pose: Arc<PoseSet>,
    catalog: Arc<PoseCatalog>,
    evaluator: Evaluator,
    locomotion: Evaluator,
    frames: FramePool,
    cells: Vec<Option<u64>>,
    locomotion_cells: Vec<Option<u64>>,
    requests: RequestBank,
    playbacks: BTreeMap<(u16, u16), (StateAnimPlayback, u64)>,
    biped: Biped,
    air: AirPrediction,
    ground: GroundSample,
    aux: AuxRows,
    rows: RequestInputs,
    switches: NativeSwitches,
    published: Arc<ModelFrames>,
    /// The body's hit list; None: it keeps its static shapes.
    hit_rig: Option<Arc<HitRig>>,
    /// The movement categories and headings of the last ticks.
    history: History,
    /// The pose shots at this command frame meet ([`super::hit`]).
    hit: Option<Arc<HitPose>>,
    /// The first failure is logged; later ones of the same kind are not.
    reported: bool,
}

/// What starts a body's pose: the pack, its set and its rest store.
#[derive(Clone)]
pub struct PoseSource {
    pub catalog: Arc<PoseCatalog>,
    pub pose: Arc<PoseSet>,
    pub rest: Arc<ModelFrames>,
    pub switches: NativeSwitches,
    pub hit: Option<Arc<HitRig>>,
}

impl std::fmt::Debug for PoseSource {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "PoseSource({:016X})", self.pose.set.guid)
    }
}

/// The retained publications a body keeps: the candidates of a tick and of
/// the one before, the combat targets, the actors' parent reads and a few
/// command frames run in one tick.
const RETAINED_FRAMES: usize = 16;

impl PoseSource {
    pub fn start(&self) -> Result<BodyPose, PoseUnavailable> {
        BodyPose::new(
            Arc::clone(&self.catalog),
            Arc::clone(&self.pose),
            &self.rest,
            RETAINED_FRAMES,
            self.switches,
        )
        .map(|mut pose| {
            pose.hit_rig.clone_from(&self.hit);
            pose
        })
    }
}

/// Whether `alias` plays a program that samples no animation (all its
/// animation rows name no resource): a static pose, which the client's render
/// path keeps showing after its request ran out ([`RequestBank::render_inputs`]).
fn static_pose(set: &Set, alias: u64) -> bool {
    let (Some(compiled), Some(item)) = (
        set.compiled.as_ref(),
        set.aliases.iter().find(|item| item.id == alias),
    ) else {
        return false;
    };
    match item.program {
        AliasProgram::Program(program) => compiled.programs[program]
            .animations
            .iter()
            .all(|animation| animation.resource == 0),
        _ => false,
    }
}

/// The client render path's rules over this frame's native evaluation: while
/// a channel holds a static-pose request (Reinhardt's raised shield), the
/// default-mask prefix stays the request's ([`RenderRules`]).
fn render_rules(set: &Set, rows: &RequestInputs) -> RenderRules {
    RenderRules {
        keep_default_mask_prefix: rows
            .channels
            .iter()
            .any(|row| row.alias != 0 && static_pose(set, row.alias)),
    }
}

/// Why a body has no live pose runtime.
#[derive(Clone, Debug)]
pub enum PoseUnavailable {
    NoCompiledSet,
    NoUpdater,
    /// An updater the server does not run (its class and decode result).
    Updater(String),
    Biped(BipedError),
}

impl BodyPose {
    /// `rest` is the body's initialized model store (its rest skeleton).
    pub fn new(
        catalog: Arc<PoseCatalog>,
        pose: Arc<PoseSet>,
        rest: &Arc<ModelFrames>,
        retained: usize,
        switches: NativeSwitches,
    ) -> Result<Self, PoseUnavailable> {
        let compiled = pose
            .set
            .compiled
            .as_ref()
            .ok_or(PoseUnavailable::NoCompiledSet)?;
        let config = pose.biped.clone()?;
        let biped = Biped::new(config, TICK_QUANTUM_US).map_err(PoseUnavailable::Biped)?;
        let bones = compiled.skeleton.bones.len();
        Ok(Self {
            frames: FramePool::new(rest, &compiled.skeleton.bones, retained),
            evaluator: Evaluator::new(bones),
            locomotion: Evaluator::new(bones),
            cells: Vec::with_capacity(compiled.parameters.len()),
            locomotion_cells: Vec::with_capacity(compiled.parameters.len()),
            requests: RequestBank::new(),
            playbacks: BTreeMap::new(),
            biped,
            air: AirPrediction::default(),
            ground: GroundSample::default(),
            aux: AuxRows::default(),
            rows: RequestInputs::default(),
            switches,
            published: Arc::clone(rest),
            hit_rig: None,
            history: History::default(),
            hit: None,
            reported: false,
            pose,
            catalog,
        })
    }

    /// The pose published for the last command frame (the rest store until
    /// a first evaluation succeeds).
    pub fn frames(&self) -> &Arc<ModelFrames> {
        &self.published
    }

    /// The compiled set this body evaluates.
    pub fn set(&self) -> &Set {
        &self.pose.set
    }

    /// The selected request rows of the last update, with the client render
    /// path's held request ([`RequestBank::render_inputs`]).
    pub fn request_rows(&self) -> &RequestInputs {
        &self.rows
    }

    /// The native `ACB8F0` rows of the last update, without the render
    /// path's held request: what the client's compiled hit test evaluates.
    pub fn native_request_rows(&self) -> &RequestInputs {
        self.requests.inputs()
    }

    /// The pose shots at the last command frame meet ([`super::hit`]).
    pub fn hit_pose(&self) -> Option<&Arc<HitPose>> {
        self.hit.as_ref()
    }

    /// `ADED50` → `B21CC0`: the updater's record block rebuilt from the
    /// tick's movement record alone, with no elapsed time, and the request
    /// table the hit test decodes from it. Both would take the record's
    /// animation block (`+384`), which this server does not send
    /// (`lucy_wire::entity::write_movement`): the requests stay empty and
    /// what only the block or the live update writes stays 0 (the landing
    /// impact 43, the turn residual 182, the gait phases 429/705, the
    /// graph-held categories 228/229/1411).
    fn hit_pose_of(&mut self, movement: &MovementInput) -> Option<Arc<HitPose>> {
        let rig = Arc::clone(self.hit_rig.as_ref()?);
        let input = UpdateInput {
            movement,
            requests: None,
            dt: 0.0,
            tick_quantum_us: TICK_QUANTUM_US,
            stop_detection: false,
            frozen: false,
            has_compiled_set: true,
            bypass_base: false,
            disable_air_category: false,
        };
        let row = self
            .biped
            .reconstruct_record(&input, &mut Angles)
            .and_then(|()| biped::history_row(movement, TICK_QUANTUM_US, &mut Angles));
        match row {
            Ok(row) => self.history.push(row),
            Err(error) => {
                self.report(format_args!("hit pose record: {error:?}"));
                return None;
            }
        }
        let compiled = self.pose.set.compiled.as_ref().expect("checked at new");
        let biped = &self.biped;
        let mut cells = Vec::with_capacity(compiled.parameters.len());
        resolve(
            &mut cells,
            &compiled.parameters,
            |key, out| biped.lookup(key, FrameSelector::Record, out),
            &RequestInputs::default(),
            &AuxRows::default(),
        );
        Some(Arc::new(HitPose::new(
            rig,
            cells.into_boxed_slice(),
            self.history,
        )))
    }

    /// The parameter cells of the last publication, by compiled declaration.
    pub fn cells(&self) -> &[Option<u64>] {
        &self.cells
    }

    /// The composed compiled-skeleton rows of the last publication.
    pub fn composed(&self) -> &[super::math::Sqt] {
        self.evaluator.composed()
    }

    fn report(&mut self, what: std::fmt::Arguments<'_>) {
        if !self.reported {
            self.reported = true;
            tracing::warn!(target: "lucy::model_pose", "{what}");
        }
    }

    /// One command frame: request admissions, the native tick, the updater,
    /// then evaluation and publication.
    pub fn tick(&mut self, tick: PoseTick<'_>) -> Arc<ModelFrames> {
        self.aux.categories = tick.categories;
        for event in tick.events {
            let result = self.apply(event);
            tracing::debug!(target: "lucy::pose", ?event, ?result, "pose request");
            if let Err(error) = result {
                self.report(format_args!("pose request: {error}"));
            }
        }
        let dt = 1.0 / (1_000_000.0 / TICK_QUANTUM_US as f32);
        self.requests.tick(dt, false, &mut NoResources);
        let set = &self.pose.set;
        self.rows = self.requests.render_inputs(|alias| static_pose(set, alias));
        let rows = self.rows;
        let selected = self.selected(&rows);
        let input = UpdateInput {
            movement: &tick.movement,
            requests: Some(&selected),
            dt,
            tick_quantum_us: TICK_QUANTUM_US,
            stop_detection: true,
            frozen: false,
            has_compiled_set: true,
            bypass_base: false,
            disable_air_category: false,
        };
        let failure = {
            let mut world = World {
                air: &mut self.air,
                ground: &mut self.ground,
                scene: tick.scene,
                movement: tick.terrain,
                translation: [
                    self.aux.translation[0],
                    self.aux.translation[1],
                    self.aux.translation[2],
                    0.0,
                ],
                failure: None,
            };
            let mut locomotion = Locomotion {
                pose: &self.pose,
                evaluator: &mut self.locomotion,
                cells: &mut self.locomotion_cells,
                rows: &rows,
                aux: &self.aux,
                catalog: &self.catalog.catalog,
                switches: self.switches,
                commands: Vec::new(),
                failure: None,
            };
            match self
                .biped
                .update(&input, &mut Angles, &mut locomotion, &mut world)
            {
                Ok(()) => None,
                Err(error) => Some(format!(
                    "{error:?} {}",
                    world
                        .failure
                        .map(|error| error.to_string())
                        .or_else(|| locomotion.failure.map(|error| error.to_string()))
                        .unwrap_or_default()
                )),
            }
        };
        if let Some(failure) = failure {
            self.report(format_args!("pose updater: {failure}"));
            return Arc::clone(&self.published);
        }
        self.hit = self.hit_pose_of(&tick.movement);
        let compiled = self.pose.set.compiled.as_ref().expect("checked at new");
        let biped = &self.biped;
        resolve(
            &mut self.cells,
            &compiled.parameters,
            |key, out| biped.lookup(key, FrameSelector::Current, out),
            &rows,
            &self.aux,
        );
        let inputs = Inputs {
            parameters: &self.cells,
            catalog: &self.catalog.catalog,
            history: None,
        };
        match self.evaluator.evaluate_with(
            &self.pose.set,
            &inputs,
            self.switches,
            render_rules(&self.pose.set, &rows),
        ) {
            Ok(composed) => match self.frames.publish(
                PoseKey {
                    frame: tick.frame,
                    revision: 0,
                },
                composed,
            ) {
                Ok(frames) => self.published = frames,
                Err(error) => self.report(format_args!("pose publication: {error:?}")),
            },
            Err(error) => self.report(format_args!("pose evaluation: {error}")),
        }
        Arc::clone(&self.published)
    }

    /// `B1D3A0`'s six rows for the updater, with the alias metadata's snap
    /// rows (`C4C5D924`).
    fn selected(&self, rows: &RequestInputs) -> SelectedRequests {
        SelectedRequests {
            rows: std::array::from_fn(|i| {
                let row = rows.channels[i];
                SelectedRequest {
                    alias: row.alias,
                    category: row.category,
                    phase: row.phase,
                    custom: row.custom_xyz,
                    snap_metadata: self.snap(row.alias),
                }
            }),
            auxiliary_categories: self.aux.categories,
            ground_translation: [
                self.aux.translation[0],
                self.aux.translation[1],
                self.aux.translation[2],
                0.0,
            ],
            suppress_turn: self.aux.flag_245,
            enable_snap_metadata: self.aux.flag_246,
        }
    }

    fn snap(&self, alias: u64) -> Option<biped::ScriptedAlias> {
        let item = self.pose.set.aliases.iter().find(|item| item.id == alias)?;
        match item.metadata.as_ref()?.subtype {
            super::source::MetadataSubtype::Snap {
                interval,
                phase,
                flag,
            } => Some(biped::ScriptedAlias {
                alias,
                residual_min: interval[0],
                residual_max: interval[1],
                minimum_phase: phase,
                reset_latch: flag != 0,
            }),
            _ => None,
        }
    }

    fn apply(&mut self, event: &lucy_script::vm::AnimationEvent) -> Result<(), String> {
        use lucy_script::vm::AnimationEvent;
        match *event {
            AnimationEvent::Play {
                instance,
                state,
                at_ms,
                request,
            } => self.play(instance, state, at_ms, request),
            AnimationEvent::Stop {
                instance,
                state,
                at_ms,
            } => {
                let Some((playback, activated)) = self.playbacks.remove(&(instance, state)) else {
                    return Ok(());
                };
                let mut current = Some(playback);
                self.requests
                    .finish_state_anim(
                        &mut current,
                        at_ms.saturating_sub(activated) as i64,
                        &mut NoResources,
                    )
                    .map(|_| ())
                    .map_err(|error| format!("{error:?}"))
            }
        }
    }

    /// `BD19A0` → `BD5810` → `ACA570`.
    fn play(
        &mut self,
        instance: u16,
        state: u16,
        at_ms: u64,
        request: lucy_script::vm::AnimationRequest,
    ) -> Result<(), String> {
        let catalog = &self.catalog.catalog;
        let priority = if request.priority == 0 {
            0
        } else {
            let resource = catalog
                .priorities
                .get(&request.priority)
                .ok_or_else(|| format!("priority {:016X} not in the pack", request.priority))?;
            (resource.value * 100.0) as i32
        };
        let item = self
            .pose
            .set
            .aliases
            .iter()
            .find(|item| item.id == request.alias)
            .ok_or_else(|| format!("alias {:016X} not in the body's set", request.alias))?;
        let metadata = item.metadata.as_ref();
        if metadata.is_some_and(|metadata| !metadata.cancellation.is_empty()) {
            return Err(format!(
                "alias {:016X}: metadata cancel rows are not supported",
                request.alias
            ));
        }
        let query_length = match item.program {
            AliasProgram::Program(program) => {
                let compiled = self.pose.set.compiled.as_ref().expect("checked at new");
                Some(compiled.programs[program].duration)
            }
            _ => None,
        };
        let flags = metadata.map_or(0, |metadata| {
            let slot = metadata.slot;
            let mut flags = 0;
            if metadata.field_881fef39 != 0 && (slot == 1 || slot == 2) {
                flags |= 8;
            }
            if metadata.field_46544ba5 != 0 {
                flags |= 0x400;
            }
            match metadata.subtype {
                super::source::MetadataSubtype::Ad53782e => flags |= 0x400,
                super::source::MetadataSubtype::Snap { .. } => flags |= 0x800,
                _ => {}
            }
            if metadata.field_5691fd28 != 0 {
                flags |= 0x10;
            }
            let channel = if (1..=5).contains(&slot) {
                slot
            } else if request.slot <= 5 {
                request.slot
            } else {
                0
            };
            if (channel == 0 || channel == 4) && metadata.flags & 3 != 0 {
                flags |= 0x200;
            }
            flags
        });
        let resolved = metadata.map(|metadata| ResolvedMetadata {
            channel_override: metadata.slot,
            duration_adjustment_frames: metadata.timing_adjustment,
            flags,
            conflicting_aliases: &[],
            resource_rules: &[],
        });
        let (prepared, lifetime) = requests::prepare_state_anim(
            StateAnimParams {
                alias: request.alias,
                category: request.category,
                priority_resource: request.priority,
                priority,
                requested_slot: request.slot,
                speed_scalar: request.speed,
                start: request.start,
                end: request.end,
                duration_seconds: request.duration,
                custom_xyz: request.custom,
                loop_no_timer: request.no_timer,
                start_is_normalized: request.start_normalized,
                end_is_normalized: request.end_normalized,
                request_flag_1000: !request.flag_6eccc859,
                stop_parameter: request.stop,
                play_mode: request.play_mode,
                suppress_automatic_finish: request.holds,
                refresh_outputs: false,
            },
            StateAnimActivation {
                elapsed_ms: 0,
                use_first_stop_mode: true,
                remove_lower_exclusive: false,
            },
            Some(ResolvedAlias {
                kind: AliasKind::Animation,
                query_length_seconds: query_length,
                record_timing: None,
            }),
            resolved,
        )
        .map_err(|error| format!("{error:?}"))?;
        let previous = self.playbacks.remove(&(instance, state));
        let elapsed = previous.map_or(0, |(_, activated)| at_ms.saturating_sub(activated) as i64);
        let mut current = previous.map(|(playback, _)| playback);
        self.requests
            .replace_state_anim(
                &mut current,
                prepared,
                lifetime,
                elapsed,
                resolved,
                &mut NoResources,
            )
            .map_err(|error| format!("{error:?}"))?;
        if let Some(playback) = current {
            self.playbacks.insert((instance, state), (playback, at_ms));
        }
        Ok(())
    }
}
