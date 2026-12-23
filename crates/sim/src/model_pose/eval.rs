//! Native compiled-program emission and execution for one gameplay pose.
//!
//! Emission follows `E5F980`/`E5FBE0` and the node handlers into the stream of
//! `B17E60`..`B18010` (32 operations, 2048 payload bytes with the native
//! alignments); execution follows `B19C80`; hierarchy composition `B1B190`.
//! Evidence: `LiveHeroPosePrograms.md`, `LiveHeroPoseAssets.md` and the
//! decompilation recorded in `LiveHeroPoseIntegration.md` (refs reports).
//!
//! This evaluates the native gameplay-publication path (`ADE1F0` →
//! `B18A30(…, 0)` → `B1B110`): its context carries no transition history
//! (`ctx+160` null, span scale `ctx+172` zero), no alias slots (`ctx+184`) and
//! elapsed time `ctx+80` zero, so the history histogram `E5F5A0` always
//! returns its empty result and selectors evaluate their current choice.
//! The client's hit test (`ADEFC0`) does supply one ([`History`]): there a
//! selector crossfades over what it chose in the last ticks.

use super::math::{
    self, DefaultMaskBlend, Mask, MaskedBlend, MathError, NativeTrig, Quaternion, Sqt,
};
use super::source::{
    AliasProgram, Catalog, Child, Compiled, Condition, Driver, Node, NodeKind, ProgramId, Set,
};

pub const MAX_OPERATIONS: usize = 32;
const PAYLOAD_BYTES: u16 = 0x800;
const REFERENCE_DEPTH: u16 = 0x30;
/// 0.0040000002 (`0x3B83126F`).
const BLEND_MIN: f32 = f32::from_bits(0x3b83_126f);
const SCALAR_EPSILON: f32 = 0.000_000_119_209_29;
const SAMPLE_EPSILON: f32 = 0.000_119_209_29;
/// 0.000099999997 (`0x38D1B717`).
const TRIANGLE_EPSILON: f32 = f32::from_bits(0x38d1_b717);

/// MINSS with the upper bound, then MAXSS with the lower bound, as native
/// code orders them (a NaN becomes the upper bound; `f32::clamp` keeps it).
fn native_clamp(x: f32, lower: f32, upper: f32) -> f32 {
    let x = if x < upper { x } else { upper };
    if x > lower { x } else { lower }
}
/// `B19C80` reads this named program channel into instance+2584.
const CHANNEL_668: u64 = 0x0D80_0000_0000_0668;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EvalError {
    /// The evaluation read a parameter the server has no producer for.
    Unproduced(u32),
    /// A native handler returned false (the client keeps its previous pose).
    Failed(&'static str),
    Math(MathError),
}

impl std::fmt::Display for EvalError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unproduced(key) => write!(out, "no producer for pose parameter {key}"),
            Self::Failed(what) => write!(out, "native pose evaluation failed: {what}"),
            Self::Math(error) => write!(out, "pose arithmetic: {error:?}"),
        }
    }
}

impl From<MathError> for EvalError {
    fn from(error: MathError) -> Self {
        Self::Math(error)
    }
}

/// Where a pop's mask array lives: the program's mask table (common child
/// rows) or the default-mask node's own array (`E5DAD0`, node+88).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MaskRef {
    None,
    Program { program: ProgramId, index: usize },
    Node { program: ProgramId, node: usize },
}

/// One emitted operation (`LiveHeroPosePrograms.md` §5.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    /// Opcode 1. Row references are one-based, zero absent.
    Sample {
        program: Option<ProgramId>,
        animation: u16,
        pose: u16,
        auxiliary: u16,
        weights: [f32; 3],
        count: i16,
        indices: [i16; 3],
    },
    /// Opcode 2: authored rest (0) or identity (nonzero).
    Rest { additive: bool },
    /// Opcode 3. Bones are one-based.
    Direction {
        reference: [f32; 4],
        yaw: f32,
        pitch: f32,
        bone: i16,
        reference_bone: i16,
    },
    /// Opcode 4.
    Push,
    /// Opcode 5.
    Pop(Pop),
    /// Opcode 6: overwrite one local rotation (one-based bone).
    Override { rotation: Quaternion, bone: i16 },
    /// Opcode 7: add to one local translation (one-based bone).
    Translate { delta: [f32; 3], bone: i16 },
}

impl Op {
    fn code(&self) -> u16 {
        match self {
            Self::Sample { .. } => 1,
            Self::Rest { .. } => 2,
            Self::Direction { .. } => 3,
            Self::Push => 4,
            Self::Pop(_) => 5,
            Self::Override { .. } => 6,
            Self::Translate { .. } => 7,
        }
    }

    /// Payload bytes and alignment of `B17E60`, `B17EF0`, `E5F1F0`,
    /// `B18010`, `B17F80`, `E5F310` and `E5F280`.
    fn layout(&self) -> (u16, u16) {
        match self {
            Self::Sample { .. } => (48, 16),
            Self::Rest { .. } | Self::Push => (1, 4),
            Self::Direction { .. } | Self::Override { .. } => (32, 16),
            Self::Pop(_) => (32, 4),
            Self::Translate { .. } => (16, 16),
        }
    }
}

/// The 32-byte pop payload. Modes 0/3 use `scalar`/`modifier`; mode2 uses
/// the signed `first`/`last`/`translation_bone` words in the same storage.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pop {
    pub mode: u32,
    pub alpha: f32,
    pub mask: Option<MaskRef>,
    pub scalar: f32,
    pub modifier: u32,
    pub first: i16,
    pub last: i16,
    pub translation_bone: i16,
    pub translation: f32,
    pub compensation: f32,
}

/// The emitted stream with native capacity accounting.
#[derive(Debug)]
pub struct Stream {
    ops: [Op; MAX_OPERATIONS],
    offsets: [u16; MAX_OPERATIONS],
    count: usize,
    used: u16,
}

impl Default for Stream {
    fn default() -> Self {
        Self {
            ops: [Op::Push; MAX_OPERATIONS],
            offsets: [0; MAX_OPERATIONS],
            count: 0,
            used: 0,
        }
    }
}

impl Stream {
    pub fn ops(&self) -> &[Op] {
        &self.ops[..self.count]
    }

    fn clear(&mut self) {
        self.count = 0;
        self.used = 0;
    }

    /// Native allocation; None is the allocator's null (a handler failure).
    fn push(&mut self, op: Op) -> Option<usize> {
        if self.count >= MAX_OPERATIONS {
            return None;
        }
        let (size, align) = op.layout();
        let offset = (self.used + align - 1) & !(align - 1);
        if u32::from(offset) + u32::from(size) > u32::from(PAYLOAD_BYTES) {
            return None;
        }
        self.ops[self.count] = op;
        self.offsets[self.count] = offset;
        self.count += 1;
        self.used = offset + size;
        Some(self.count - 1)
    }

    fn last_code(&self, back: usize) -> Option<u16> {
        (self.count > back).then(|| self.ops[self.count - 1 - back].code())
    }

    /// Drop the newest `n` entries (`B19040` and its inlined copies).
    fn drop_last(&mut self, n: usize) {
        let n = n.min(self.count);
        if n != 0 {
            self.count -= n;
            self.used = self.offsets[self.count];
        }
    }

    /// `B19040(stream, allow_rest)`: remove an empty Push/Pop, or (when
    /// allowed) a Push/Rest/Pop; true when removed.
    fn remove_empty(&mut self, allow_rest: bool) -> bool {
        if self.count <= 2 || self.last_code(0) != Some(5) {
            return false;
        }
        match self.last_code(1) {
            Some(4) => {
                self.drop_last(2);
                true
            }
            Some(2) if allow_rest && self.count > 3 && self.last_code(2) == Some(4) => {
                self.drop_last(3);
                true
            }
            _ => false,
        }
    }

    /// `E5FDC0`: room for one more 16-aligned sample and one more entry.
    fn preflight(&self) -> bool {
        self.count < MAX_OPERATIONS && ((self.used + 15) & 0xFFF0) + 48 <= PAYLOAD_BYTES
    }

    fn pop_mut(&mut self, index: usize) -> &mut Pop {
        match &mut self.ops[index] {
            Op::Pop(pop) => pop,
            _ => unreachable!("pop index names a pop"),
        }
    }
}

/// Process-wide native switches the evaluator reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeSwitches {
    /// `byte_7FF78BC27130`: opcode 3 runs only when nonzero.
    pub direction_ik: bool,
    /// Low byte of `word_7FF78BD3EB28` (`B1B190` scale inheritance).
    pub inherit_scale: bool,
    /// `dword_7FF78C1E084C`: the CRT sine/cosine path.
    pub trig: NativeTrig,
    /// `dword_7FF78BD34F40` when nonnegative, else 0xFFFF (`B19A30`).
    pub common_child_limit: u16,
}

/// What one evaluation reads besides the immutable set.
pub struct Inputs<'a> {
    /// One cell per compiled root declaration (`Compiled::parameters`), as
    /// `B1B570` resolved it; None: no server producer for that key.
    pub parameters: &'a [Option<u64>],
    pub catalog: &'a Catalog,
    /// `ctx+160`: None on the gameplay publication's path.
    pub history: Option<&'a History>,
}

/// The ticks an authored span can reach back: the longest shipped span is 8,
/// at [`History::SCALE`] 17 ticks before the evaluated one.
pub const HISTORY_ROWS: usize = 18;

/// The movement records a body's updater kept (`B221E0` → `E5F490`), as the
/// hit test's context reads them: one row a tick, newest (the evaluated
/// tick) first.
#[derive(Clone, Copy, Debug)]
pub struct History {
    rows: [HistoryRow; HISTORY_ROWS],
    len: usize,
}

/// The kept keys a shipped selector reads, as whole cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HistoryRow {
    /// Key 9, the input heading.
    pub heading: u64,
    /// Key 24, the movement category.
    pub category: u64,
}

impl Default for History {
    fn default() -> Self {
        Self {
            rows: [HistoryRow::default(); HISTORY_ROWS],
            len: 0,
        }
    }
}

impl History {
    /// `ADEFC0`: 33333.336 over the tick quantum, ticks per authored unit.
    const SCALE: f32 = 33_333.336 / super::body::TICK_QUANTUM_US as f32;

    /// The next tick's row; the oldest falls out.
    pub fn push(&mut self, row: HistoryRow) {
        self.rows.copy_within(..HISTORY_ROWS - 1, 1);
        self.rows[0] = row;
        self.len = (self.len + 1).min(HISTORY_ROWS);
    }

    /// `E5D550`'s and `E5DDC0`'s window: half away from zero, then cut.
    fn window(span: u8) -> usize {
        (f32::from(span) * Self::SCALE + 0.5) as usize
    }
}

/// Reusable per-body evaluator storage: the stream, the native pose stack
/// (`instance+2352`) and the base buffer (`instance+2336`). Reused stack
/// buffers keep their old rows exactly as native `B19350` does.
/// Rules of the client's render animation laid over the native compiled
/// path (`LiveHeroPoseIntegration.md`, "Render-path stand-ins"). The native
/// path is [`RenderRules::NATIVE`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderRules {
    /// Keep the selected child's bones before a default-mask node's `first`
    /// instead of the native mode-2 prefix copy from its default child
    /// (`B19C80` pop mode 2 copies them from the pushed child). The client
    /// draws Reinhardt's held shield (bone 140, in that prefix) on the aim
    /// frame while the legs lag the aim by more than 45° and in the air,
    /// where the native copy would put it on the locomotion arm.
    pub keep_default_mask_prefix: bool,
}

impl RenderRules {
    pub const NATIVE: Self = Self {
        keep_default_mask_prefix: false,
    };
}

pub struct Evaluator {
    stream: Stream,
    base: Box<[Sqt]>,
    stack: Vec<Box<[Sqt]>>,
    depth: usize,
    scratch: [Quaternion; 64],
    channel_668: f32,
    render: RenderRules,
    /// The prefix [`RenderRules::keep_default_mask_prefix`] keeps.
    kept: Box<[Sqt]>,
}

#[derive(Clone, Copy)]
struct Frame {
    program: ProgramId,
    /// `ctx+208`, local to each program frame (`E5F980` copies the context).
    budget: u16,
    /// `ctx+212`.
    depth: u16,
}

/// See [`Emit::kept`].
#[derive(Clone, Copy)]
enum Kept {
    Heading,
    Category,
}

struct Emit<'a> {
    set: &'a Set,
    compiled: &'a Compiled,
    inputs: &'a Inputs<'a>,
    limit: u16,
}

impl Evaluator {
    pub fn new(bones: usize) -> Self {
        Self {
            stream: Stream::default(),
            base: vec![Sqt::IDENTITY; bones].into_boxed_slice(),
            stack: Vec::new(),
            depth: 0,
            scratch: [math::IDENTITY_ROTATION; 64],
            channel_668: 1.0,
            render: RenderRules::NATIVE,
            kept: vec![Sqt::IDENTITY; bones].into_boxed_slice(),
        }
    }

    pub fn stream(&self) -> &Stream {
        &self.stream
    }

    /// The composed rows of the last successful [`Self::evaluate`].
    pub fn composed(&self) -> &[Sqt] {
        &self.base
    }

    /// `B19A30` + `B19C80` + `B1B190`: the set's default program, executed
    /// and composed into model space. On error the base rows may be partly
    /// written; the caller publishes nothing (native keeps its old pose).
    pub fn evaluate(
        &mut self,
        set: &Set,
        inputs: &Inputs<'_>,
        switches: NativeSwitches,
    ) -> Result<&[Sqt], EvalError> {
        self.evaluate_with(set, inputs, switches, RenderRules::NATIVE)
    }

    /// [`Self::evaluate`] with the client render path's `rules` over it.
    pub fn evaluate_with(
        &mut self,
        set: &Set,
        inputs: &Inputs<'_>,
        switches: NativeSwitches,
        rules: RenderRules,
    ) -> Result<&[Sqt], EvalError> {
        self.render = rules;
        let compiled = set
            .compiled
            .as_ref()
            .ok_or(EvalError::Failed("set without a compiled root"))?;
        if compiled.skeleton.bones.len() != self.base.len() {
            return Err(EvalError::Math(MathError::WidthMismatch));
        }
        self.stream.clear();
        let emit = Emit {
            set,
            compiled,
            inputs,
            limit: switches.common_child_limit,
        };
        let frame = Frame {
            program: usize::MAX,
            budget: 0,
            depth: 0,
        };
        if !emit.alias(&mut self.stream, frame, set.default_alias, false)? {
            return Err(EvalError::Failed("default alias"));
        }
        self.execute(compiled, switches)?;
        math::compose_hierarchy(
            &mut self.base,
            &compiled.skeleton.parents,
            switches.inherit_scale,
        )?;
        Ok(&self.base)
    }

    /// Emission only (the `B1E500` locomotion callback reads the stream).
    pub fn emit(
        &mut self,
        set: &Set,
        inputs: &Inputs<'_>,
        switches: NativeSwitches,
    ) -> Result<&[Op], EvalError> {
        let compiled = set
            .compiled
            .as_ref()
            .ok_or(EvalError::Failed("set without a compiled root"))?;
        self.stream.clear();
        let emit = Emit {
            set,
            compiled,
            inputs,
            limit: switches.common_child_limit,
        };
        let frame = Frame {
            program: usize::MAX,
            budget: 0,
            depth: 0,
        };
        if !emit.alias(&mut self.stream, frame, set.default_alias, false)? {
            return Err(EvalError::Failed("default alias"));
        }
        Ok(self.stream.ops())
    }

    fn top(&mut self) -> &mut [Sqt] {
        if self.depth == 0 {
            &mut self.base
        } else {
            &mut self.stack[self.depth - 1]
        }
    }

    /// `B19C80`.
    fn execute(&mut self, compiled: &Compiled, switches: NativeSwitches) -> Result<(), EvalError> {
        self.channel_668 = 1.0;
        self.depth = 0;
        let bones = self.base.len();
        let skeleton = &compiled.skeleton;
        for index in 0..self.stream.count {
            match self.stream.ops[index] {
                Op::Sample {
                    program,
                    animation,
                    pose,
                    auxiliary: _,
                    weights,
                    count,
                    indices,
                } => {
                    if pose == 0 {
                        // No pose row: the program's animation metadata row
                        // chooses rest or identity by its flag bit 2.
                        let Some(program) = program.filter(|_| animation != 0) else {
                            return Err(EvalError::Failed("unresolvable sample"));
                        };
                        let row = compiled.programs[program]
                            .animations
                            .get(usize::from(animation) - 1)
                            .ok_or(EvalError::Failed("sample animation row"))?;
                        let additive = row.flags & 2 != 0;
                        rest(self.top(), skeleton.rest.as_ref(), additive)?;
                        continue;
                    }
                    let row = &compiled.poses[usize::from(pose) - 1];
                    let additive = row.flags & 1 != 0;
                    let count = usize::try_from(count).unwrap_or(0);
                    if count == 0 || count > 3 {
                        return Err(EvalError::Failed("sample count"));
                    }
                    let output = self.top();
                    for (bone, out) in output.iter_mut().enumerate() {
                        let mut samples = [Sqt::ZERO; 3];
                        for (slot, &sample) in indices[..count].iter().enumerate() {
                            let sample = usize::try_from(sample)
                                .ok()
                                .filter(|&sample| sample < usize::from(row.sample_count))
                                .ok_or(EvalError::Failed("sample index"))?;
                            samples[slot] = row.samples[sample * bones + bone];
                        }
                        *out = math::sample_bone(&samples[..count], &weights[..count])?;
                    }
                    if !additive
                        && row.flags & 2 == 0
                        && let Some(program) = program
                        && let Some(&(_, value)) = compiled.programs[program]
                            .float_values
                            .iter()
                            .find(|(id, _)| *id == CHANNEL_668)
                    {
                        self.channel_668 = value;
                    }
                }
                Op::Rest { additive } => rest(self.top(), skeleton.rest.as_ref(), additive)?,
                Op::Direction {
                    reference,
                    yaw,
                    pitch,
                    bone,
                    reference_bone,
                } => {
                    if !switches.direction_ik {
                        continue;
                    }
                    let (Ok(bone), Ok(reference_bone)) = (
                        usize::try_from(i32::from(bone) - 1),
                        usize::try_from(i32::from(reference_bone) - 1),
                    ) else {
                        return Err(EvalError::Math(MathError::BoneOutOfRange));
                    };
                    let target = math::direction_target(yaw, pitch, switches.trig);
                    let parents = &skeleton.parents;
                    let (pose, scratch) = if self.depth == 0 {
                        (&mut self.base[..], &mut self.scratch)
                    } else {
                        (&mut self.stack[self.depth - 1][..], &mut self.scratch)
                    };
                    math::direction_ik_toward(
                        pose,
                        parents,
                        bone,
                        reference_bone,
                        reference,
                        target,
                        scratch,
                    )?;
                }
                Op::Push => {
                    self.depth += 1;
                    if self.stack.len() < self.depth {
                        self.stack
                            .push(vec![Sqt::IDENTITY; bones].into_boxed_slice());
                    }
                }
                Op::Pop(pop) => self.pop(compiled, pop)?,
                Op::Override { rotation, bone } => {
                    let bone = usize::try_from(i32::from(bone) - 1)
                        .ok()
                        .filter(|&bone| bone < bones)
                        .ok_or(EvalError::Math(MathError::BoneOutOfRange))?;
                    self.top()[bone].rotation = rotation;
                }
                Op::Translate { delta, bone } => {
                    let bone = usize::try_from(i32::from(bone) - 1)
                        .ok()
                        .filter(|&bone| bone < bones)
                        .ok_or(EvalError::Math(MathError::BoneOutOfRange))?;
                    math::add_translation(&mut self.top()[bone], delta);
                }
            }
        }
        Ok(())
    }

    fn pop(&mut self, compiled: &Compiled, pop: Pop) -> Result<(), EvalError> {
        // Underflow falls back to the base descriptor.
        let src_index = self.depth;
        if self.depth > 0 {
            self.depth -= 1;
        }
        if src_index == 0 {
            // Popping the base onto itself: the native combine still runs
            // with dst == src; keep the identity of that degenerate case.
            return Err(EvalError::Failed("pose stack underflow"));
        }
        let (lower, upper) = self.stack.split_at_mut(src_index - 1);
        let src: &[Sqt] = &upper[0];
        let dst: &mut [Sqt] = if self.depth == 0 {
            &mut self.base
        } else {
            &mut lower[self.depth - 1]
        };
        let mask = |reference: Option<MaskRef>| -> Option<&[f32]> {
            match reference? {
                MaskRef::None => None,
                MaskRef::Program { program, index } => {
                    compiled.programs[program].masks.get(index).map(|m| &m[..])
                }
                MaskRef::Node { program, node } => match compiled.programs[program].nodes[node]
                    .as_ref()
                    .map(|node| &node.kind)
                {
                    Some(NodeKind::DefaultMask { mask, .. }) => Some(&mask[..]),
                    _ => None,
                },
            }
        };
        match pop.mode {
            0 | 3 => {
                let mode = if pop.mode == 3 {
                    MaskedBlend::Normal
                } else {
                    MaskedBlend::Additive
                };
                let values = mask(pop.mask);
                let mask = match values {
                    Some(values) => Mask::Bones(values),
                    None => Mask::Scalar(pop.scalar),
                };
                math::blend_masked(dst, src, pop.alpha, mask, pop.modifier, mode)?;
            }
            1 => {
                for (dst, &src) in dst.iter_mut().zip(src) {
                    math::blend_normal(dst, src, pop.alpha);
                }
            }
            2 => {
                // Render-path stand-in: the native kernel runs unchanged and
                // the kept prefix of the selected child is put back after it.
                let keep = if self.render.keep_default_mask_prefix {
                    let first = usize::try_from(pop.first).unwrap_or(0).min(dst.len());
                    self.kept[..first].copy_from_slice(&dst[..first]);
                    first
                } else {
                    0
                };
                math::blend_default_mask(
                    dst,
                    src,
                    &compiled.skeleton.parents,
                    mask(pop.mask),
                    DefaultMaskBlend {
                        first: pop.first,
                        last: pop.last,
                        translation_bone: pop.translation_bone,
                        translation_preservation: pop.translation,
                        hierarchy_compensation: pop.compensation,
                        channel_668: self.channel_668,
                    },
                    &mut self.scratch,
                )?;
                dst[..keep].copy_from_slice(&self.kept[..keep]);
            }
            _ => {}
        }
        Ok(())
    }
}

/// `E60D70`: identity rows for additive, else the decoded authored rest.
fn rest(out: &mut [Sqt], rest: &[Sqt], additive: bool) -> Result<(), EvalError> {
    if rest.len() != out.len() {
        return Err(EvalError::Math(MathError::WidthMismatch));
    }
    if additive {
        out.fill(Sqt::IDENTITY);
    } else {
        out.copy_from_slice(rest);
    }
    Ok(())
}

impl Emit<'_> {
    fn node(&self, program: ProgramId, index: usize) -> Option<&Node> {
        self.compiled.programs[program].nodes.get(index)?.as_ref()
    }

    /// `E5FFD0`: the low float of a mapped parameter; 0 → 0.0; 255 → the
    /// context's elapsed time (zero on this path).
    fn scalar(&self, frame: Frame, index: u8) -> Result<f32, EvalError> {
        match index {
            0 | 255 => Ok(0.0),
            index => Ok(f32::from_bits(self.cell(frame, index)? as u32)),
        }
    }

    /// `E60050`: the whole mapped cell; 0 for index 0 or failed bounds.
    fn cell(&self, frame: Frame, index: u8) -> Result<u64, EvalError> {
        if index == 0 {
            return Ok(0);
        }
        let program = &self.compiled.programs[frame.program];
        let Some(&global) = program.parameters.get(usize::from(index) - 1) else {
            return Ok(0);
        };
        let Ok(global) = usize::try_from(global) else {
            return Err(EvalError::Failed("negative parameter mapping"));
        };
        let Some(cell) = self.inputs.parameters.get(global) else {
            return Ok(0);
        };
        cell.ok_or(EvalError::Unproduced(
            self.compiled.parameters[global] & 0x7FFF_FFFF,
        ))
    }

    /// `E61010`.
    fn driver(&self, frame: Frame, driver: &Driver) -> Result<f32, EvalError> {
        let mut x = if driver.parameter != 0 {
            self.scalar(frame, driver.parameter)? * driver.scale + driver.bias
        } else {
            driver.scale
        };
        if driver.clamp {
            x = native_clamp(x, -1.0, 1.0);
        } else if driver.wrap {
            while x < -1.0 {
                x += 2.0;
            }
            while x > 1.0 {
                x -= 2.0;
            }
        }
        match driver.shape {
            2 => x *= x.abs(),
            3 => x = x * (x * x),
            _ => {}
        }
        Ok(x)
    }

    /// `A699A40`: the program an alias names in the bound set (slot 0; the
    /// server binds no layered sets). A null program falls through to lower
    /// slots, so here it is not found.
    fn alias_program(&self, alias: u64) -> Option<ProgramId> {
        if alias == 0 {
            return None;
        }
        for item in self.set.aliases.iter().filter(|item| item.id == alias) {
            match item.program {
                AliasProgram::Program(program) => return Some(program),
                AliasProgram::Missing => continue,
                AliasProgram::WrongClass(_) | AliasProgram::UnboundProgram => return None,
            }
        }
        None
    }

    /// `A699B80`: the first item row with this alias.
    fn alias_exists(&self, alias: u64) -> bool {
        self.set.aliases.iter().any(|item| item.id == alias)
    }

    /// `E5FAF0`: true/false is the native char return.
    fn alias(
        &self,
        stream: &mut Stream,
        frame: Frame,
        alias: u64,
        additive: bool,
    ) -> Result<bool, EvalError> {
        match self.alias_program(alias) {
            Some(program) => self.program(stream, frame, program, additive),
            None => Ok(additive),
        }
    }

    /// `E5F980`: a fresh context frame on the program; node0 or rest.
    fn program(
        &self,
        stream: &mut Stream,
        caller: Frame,
        program: ProgramId,
        additive: bool,
    ) -> Result<bool, EvalError> {
        let frame = Frame { program, ..caller };
        if self.node(program, 0).is_some() {
            self.eval(stream, frame, 0, additive)
        } else {
            Ok(stream.push(Op::Rest { additive }).is_some())
        }
    }

    /// `E624B0`.
    fn child(
        &self,
        stream: &mut Stream,
        frame: Frame,
        index: i32,
        additive: bool,
    ) -> Result<bool, EvalError> {
        if let Ok(index) = usize::try_from(index)
            && self.node(frame.program, index).is_some()
        {
            self.eval(stream, frame, index, additive)
        } else {
            Ok(stream.push(Op::Rest { additive }).is_some())
        }
    }

    /// `E5FBE0` and the node handlers.
    fn eval(
        &self,
        stream: &mut Stream,
        mut frame: Frame,
        index: usize,
        additive: bool,
    ) -> Result<bool, EvalError> {
        let node = self
            .node(frame.program, index)
            .ok_or(EvalError::Failed("null node"))?;
        let ok = match &node.kind {
            NodeKind::Reference {
                alias,
                parameter,
                program,
            } => {
                frame.depth += 1;
                if frame.depth >= REFERENCE_DEPTH {
                    return Ok(false);
                }
                let ok = if let Some(program) = *program {
                    self.program(stream, frame, program, additive)?
                } else {
                    let mut target = *alias;
                    if *parameter != 0 {
                        let value = self.cell(frame, *parameter)?;
                        if value != 0 {
                            target = value;
                        }
                    }
                    self.alias(stream, frame, target, additive)?
                };
                frame.depth -= 1;
                ok
            }
            NodeKind::Sample {
                scale,
                bias,
                animation,
                pose,
                auxiliary,
                count,
                parameter,
                wrap,
                ..
            } => self.sample(
                stream, frame, additive, *scale, *bias, *animation, *pose, *auxiliary, *count,
                *parameter, *wrap,
            )?,
            NodeKind::Grid {
                x,
                y,
                pose,
                width,
                height,
            } => self.grid(stream, frame, x, y, *pose, *width, *height)?,
            NodeKind::Scalar {
                children,
                points,
                driver,
                blend,
            } => self.scalar_selector(stream, frame, additive, children, points, driver, *blend)?,
            NodeKind::Planar {
                children,
                points,
                x,
                y,
                blend,
            } => self.planar(stream, frame, additive, children, points, x, y, *blend)?,
            NodeKind::Ordered {
                children,
                conditions,
            } => {
                // E5D2A0 with E5F130: first passing row from 0, else -1.
                let mut selected = -1;
                for (row, condition) in conditions.iter().enumerate() {
                    if self.condition(frame, *condition)? {
                        selected = i32::from(children[row]);
                        break;
                    }
                }
                self.child(stream, frame, selected, additive)?
            }
            NodeKind::DefaultMask { .. } => {
                return self.default_mask(stream, frame, index, node, additive);
            }
            NodeKind::Tag {
                tags,
                children,
                spans,
                transitions,
                parameter,
            } => {
                // E5F040 without slots, E61450, then the histogram.
                let actual = if *parameter != 0 {
                    self.cell(frame, *parameter)?
                } else {
                    0
                };
                let selected = self.tag(tags, children, actual);
                if self.inputs.history.is_some() && !transitions.is_empty() {
                    return Err(EvalError::Failed("authored tag transitions"));
                }
                let span = children
                    .iter()
                    .position(|&child| i32::from(child) == selected)
                    .and_then(|index| spans.get(index).copied())
                    .unwrap_or(0);
                self.crossfade(
                    stream,
                    frame,
                    additive,
                    selected,
                    *parameter,
                    span,
                    |cell| self.tag(tags, children, cell),
                )?
            }
            NodeKind::Quantized {
                intervals,
                children,
                parameter,
                span,
            } => {
                let value = self.scalar(frame, *parameter)?;
                let selected = quantized(intervals, children, value);
                self.crossfade(
                    stream,
                    frame,
                    additive,
                    selected,
                    *parameter,
                    *span,
                    |cell| quantized(intervals, children, f32::from_bits(cell as u32)),
                )?
            }
            NodeKind::Direction {
                selected,
                items,
                yaw,
                pitch,
            } => {
                if !self.child(stream, frame, i32::from(*selected), additive)? {
                    return Ok(false);
                }
                if !items.is_empty() {
                    let yaw = self.driver(frame, yaw)?;
                    let pitch = self.driver(frame, pitch)?;
                    for item in items.iter() {
                        let op = Op::Direction {
                            reference: [
                                item.reference[0],
                                item.reference[1],
                                item.reference[2],
                                0.0,
                            ],
                            yaw,
                            pitch,
                            bone: item.bone,
                            reference_bone: item.reference_bone,
                        };
                        if stream.push(op).is_none() {
                            return Ok(false);
                        }
                    }
                }
                true
            }
            NodeKind::Euler {
                selected,
                bones,
                rotations,
                yaw,
                pitch,
                roll,
            } => {
                if !self.child(stream, frame, i32::from(*selected), additive)? {
                    return Ok(false);
                }
                let yaw = self.driver(frame, yaw)?;
                let pitch = self.driver(frame, pitch)?;
                let roll = self.driver(frame, roll)?;
                for (bone, authored) in bones.iter().zip(rotations.iter()) {
                    let rotation =
                        math::euler_override(yaw, pitch, roll, *authored, NativeTrig::Sse2);
                    if stream
                        .push(Op::Override {
                            rotation,
                            bone: bone.wrapping_add(1),
                        })
                        .is_none()
                    {
                        return Ok(false);
                    }
                }
                true
            }
        };
        if !ok {
            return Ok(false);
        }
        self.common_children(stream, frame, &node.children, additive)
    }

    #[expect(clippy::too_many_arguments, reason = "E5CCA0's node fields")]
    fn sample(
        &self,
        stream: &mut Stream,
        frame: Frame,
        additive: bool,
        scale: f32,
        bias: f32,
        animation: i16,
        pose: i16,
        auxiliary: i16,
        count: u8,
        parameter: u8,
        wrap: bool,
    ) -> Result<bool, EvalError> {
        if pose < 0 && animation < 0 {
            return Ok(stream.push(Op::Rest { additive }).is_some());
        }
        let mut t = scale;
        if parameter != 0 {
            let original = self.scalar(frame, parameter)? * t + bias;
            t = original;
            if wrap {
                let sign = if original < 0.0 { -1.0 } else { 1.0 };
                let mut z = sign * original + 1.0;
                let exponent = ((z.to_bits() >> 23) as i32 - 127) as i8;
                if exponent > 0 {
                    z = f32::from_bits(((z.to_bits() << exponent) & 0x7F_FFFF) | 0x3F80_0000);
                }
                let mut wrapped = (z - 1.0) * sign;
                if original < 0.0 {
                    wrapped += 1.0;
                }
                t = if wrapped >= 0.999_880_8 { 0.0 } else { wrapped };
            }
        }
        let (indices, weights, n) = if count != 0 {
            let mut indices = [i16::from(count >> 1), 0];
            let mut weights = [1.0, 0.0];
            if parameter != 0 && count > 1 {
                let last = f32::from(count - 1);
                let x = (last * t).min(last - SAMPLE_EPSILON).max(0.0);
                let i = x as i32 as i16;
                indices = [i, i + 1];
                weights[1] = x - f32::from(i);
                weights[0] = 1.0 - weights[1];
            }
            (indices, weights, 2)
        } else {
            ([0, 0], [0.0, 0.0], 0)
        };
        let op = sample_command(
            Some(frame.program),
            animation,
            if count != 0 { pose } else { -1 },
            &indices[..n],
            &weights[..n],
        );
        let _ = auxiliary;
        Ok(stream.push(op).is_some())
    }

    #[expect(clippy::too_many_arguments, reason = "E5CF20's node fields")]
    fn grid(
        &self,
        stream: &mut Stream,
        frame: Frame,
        x: &Driver,
        y: &Driver,
        pose: i16,
        width: u8,
        height: u8,
    ) -> Result<bool, EvalError> {
        if width == 0 || height == 0 {
            return Ok(false);
        }
        let axis = |driver: &Driver, n: u8| -> Result<(i32, f32), EvalError> {
            if n > 1 {
                let last = f32::from(n - 1);
                let u = (((self.driver(frame, driver)? + 1.0) * 0.5) * last)
                    .min(last - SAMPLE_EPSILON)
                    .max(0.0);
                let i = u as i32;
                Ok((i, u - f32::from(i as i16)))
            } else {
                Ok((i32::from(n >> 1), 0.0))
            }
        };
        let (i, mut a) = axis(x, width)?;
        let (j, mut b) = axis(y, height)?;
        let w = i32::from(width);
        let k = (i + j * w) as u16 as i16;
        let (indices, weights, n): ([i16; 3], [f32; 3], usize) = if a >= BLEND_MIN {
            if b >= BLEND_MIN {
                if b <= -TRIANGLE_EPSILON || a <= -TRIANGLE_EPSILON || b + a >= 1.0002 {
                    b = 1.0 - b;
                    a = 1.0 - a;
                    let up = (i + w * (j + 1)) as u16 as i16;
                    (
                        [up + 1, up, up + 1 - width as i16],
                        [1.0 - (a + b), a, b],
                        3,
                    )
                } else {
                    ([k, k + 1, k + width as i16], [1.0 - (a + b), a, b], 3)
                }
            } else {
                ([k, k + 1, 0], [1.0 - a, a, 0.0], 2)
            }
        } else if b >= BLEND_MIN {
            ([k, k + width as i16, 0], [1.0 - b, b, 0.0], 2)
        } else {
            ([k, 0, 0], [1.0, 0.0, 0.0], 1)
        };
        let op = sample_command(Some(frame.program), -2, pose, &indices[..n], &weights[..n]);
        Ok(stream.push(op).is_some())
    }

    #[expect(clippy::too_many_arguments, reason = "E5D310's node fields")]
    fn scalar_selector(
        &self,
        stream: &mut Stream,
        frame: Frame,
        additive: bool,
        children: &[u8],
        points: &[f32],
        driver: &Driver,
        blend: bool,
    ) -> Result<bool, EvalError> {
        if !blend {
            // E5FE00 → E5EBA0: nearest authored scalar, strict `<`.
            let x = self.driver(frame, driver)?;
            let mut best = -1;
            let mut distance = f32::MAX;
            for (row, &point) in points.iter().enumerate() {
                let d = (x - point).abs();
                if d < distance {
                    distance = d;
                    best = i32::from(children[row]);
                }
            }
            return self.child(stream, frame, best, additive);
        }
        let mut x = self.driver(frame, driver)?;
        let mut upper_value = x;
        let mut upper = points.len();
        for (row, &threshold) in points.iter().enumerate() {
            if row == 0 {
                x = threshold.max(x);
            }
            if x < threshold {
                upper = row;
                upper_value = threshold;
                break;
            }
        }
        let Some(lower) = upper.checked_sub(1) else {
            return Ok(stream.push(Op::Rest { additive }).is_some());
        };
        let lower_child = i32::from(children[lower]);
        if upper >= points.len() {
            return self.child(stream, frame, lower_child, additive);
        }
        let upper_child = i32::from(children[upper]);
        let d = upper_value - points[lower];
        let r = 1.0 / d;
        let w = (2.0 * r - (r * r) * d) * (x - points[lower]);
        if w < BLEND_MIN {
            return self.child(stream, frame, lower_child, additive);
        }
        if w > f32::from_bits(0x3f7e_f9db) {
            return self.child(stream, frame, upper_child, additive);
        }
        if !self.child(stream, frame, lower_child, additive)? {
            return Ok(false);
        }
        self.blend_child(stream, frame, upper_child, additive, w)
    }

    /// `E5F5A0` and its callers' loop: the choices a selector made over the
    /// `span` before the evaluated tick, in the order the walk back meets
    /// them, each blended over the ones before it by its share of the
    /// window. `choose` is the choice a kept row gives; None: the history
    /// does not keep the node's key, so nothing is known (the callbacks'
    /// -1) and `selected` stands alone.
    #[expect(clippy::too_many_arguments, reason = "the two node handlers' context")]
    fn crossfade(
        &self,
        stream: &mut Stream,
        frame: Frame,
        additive: bool,
        selected: i32,
        parameter: u8,
        span: u8,
        choose: impl Fn(u64) -> i32,
    ) -> Result<bool, EvalError> {
        let window = History::window(span);
        let (Some(history), Some(key)) = (self.inputs.history, self.kept(frame, parameter)) else {
            return self.child(stream, frame, selected, additive);
        };
        if window == 0 {
            return self.child(stream, frame, selected, additive);
        }
        // Native keeps eight entries and drops the counts of any further.
        let mut entries = [(-1, 0_usize); 8];
        let mut used = 0;
        let mut add = |choice: i32| {
            if choice < 0 {
                return;
            }
            if let Some(entry) = entries[..used].iter_mut().find(|entry| entry.0 == choice) {
                entry.1 += 1;
            } else if let Some(entry) = entries.get_mut(used) {
                *entry = (choice, 1);
                used += 1;
            }
        };
        add(selected);
        let mut last = selected;
        for back in 1..=window {
            // Before the first kept row the oldest known choice stands.
            if let Some(row) = history.rows[..history.len].get(back) {
                let choice = choose(match key {
                    Kept::Heading => row.heading,
                    Kept::Category => row.category,
                });
                if choice >= 0 {
                    last = choice;
                }
            }
            add(last);
        }
        if used <= 1 {
            return self.child(stream, frame, selected, additive);
        }
        for (index, &(choice, count)) in entries[..used].iter().enumerate() {
            let drawn = if index == 0 {
                self.child(stream, frame, choice, additive)?
            } else {
                let share = count as f32 / window as f32;
                self.blend_child(stream, frame, choice, additive, share)?
            };
            if !drawn {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Which kept key a node's parameter is (`E5FF50` against the
    /// history's own list `[0x80000009, 24, 229, 0x800005DA]`; no shipped
    /// selector with a span reads the other two).
    fn kept(&self, frame: Frame, index: u8) -> Option<Kept> {
        let program = &self.compiled.programs[frame.program];
        let global = *program.parameters.get(usize::from(index).checked_sub(1)?)?;
        match self.compiled.parameters[usize::try_from(global).ok()?] {
            0x8000_0009 => Some(Kept::Heading),
            24 => Some(Kept::Category),
            _ => None,
        }
    }

    /// Push; evaluate; Pop(mode1, w), removing an empty pair (`B19040`).
    fn blend_child(
        &self,
        stream: &mut Stream,
        frame: Frame,
        child: i32,
        additive: bool,
        weight: f32,
    ) -> Result<bool, EvalError> {
        if stream.push(Op::Push).is_none() {
            return Ok(false);
        }
        if !self.child(stream, frame, child, additive)? {
            return Ok(false);
        }
        let Some(pop) = stream.push(Op::Pop(Pop::default())) else {
            return Ok(false);
        };
        if !stream.remove_empty(false) {
            let pop = stream.pop_mut(pop);
            pop.mode = 1;
            pop.alpha = weight;
        }
        Ok(true)
    }

    #[expect(clippy::too_many_arguments, reason = "E5D550's node fields")]
    fn planar(
        &self,
        stream: &mut Stream,
        frame: Frame,
        additive: bool,
        children: &[u8],
        points: &[[f32; 2]],
        x: &Driver,
        y: &Driver,
        blend: bool,
    ) -> Result<bool, EvalError> {
        let d = [self.driver(frame, x)?, self.driver(frame, y)?];
        let distance = |p: [f32; 2]| {
            let v = [d[0] - p[0], d[1] - p[1]];
            v[0] * v[0] + v[1] * v[1]
        };
        if !blend {
            let mut best = -1;
            let mut nearest = f32::MAX;
            for (row, &point) in points.iter().enumerate() {
                let distance = distance(point);
                if distance < nearest {
                    nearest = distance;
                    best = i32::from(children[row]);
                }
            }
            return self.child(stream, frame, best, additive);
        }
        let mut nearest: [(usize, f32); 3] = [(usize::MAX, f32::MAX); 3];
        for (row, &point) in points.iter().enumerate() {
            let distance = distance(point);
            for slot in 0..3 {
                if distance < nearest[slot].1 {
                    nearest[slot..].rotate_right(1);
                    nearest[slot] = (row, distance);
                    break;
                }
            }
        }
        if nearest[0].0 == usize::MAX {
            return self.child(stream, frame, -1, additive);
        }
        if !self.child(stream, frame, i32::from(children[nearest[0].0]), additive)? {
            return Ok(false);
        }
        let mut p = points[nearest[0].0];
        for &(row, _) in &nearest[1..] {
            if row == usize::MAX {
                break;
            }
            let c = points[row];
            let v = [c[0] - p[0], c[1] - p[1]];
            let n2 = v[0] * v[0] + v[1] * v[1];
            if n2 >= SAMPLE_EPSILON {
                let mut r = 1.0 / n2.sqrt();
                r = (3.0 - n2 * (r * r)) * (r * 0.5);
                let w = ((r * v[0]) * (d[0] - p[0]) + (r * v[1]) * (d[1] - p[1])) * r;
                // MAXSS with 0, then MINSS with 1.
                let w = if w > 0.0 { w } else { 0.0 };
                let w = if w < 1.0 { w } else { 1.0 };
                if w >= BLEND_MIN {
                    if !self.blend_child(stream, frame, i32::from(children[row]), additive, w)? {
                        return Ok(false);
                    }
                    p = [p[0] + w * v[0], p[1] + w * v[1]];
                }
            }
        }
        Ok(true)
    }

    /// `E5DAD0`.
    fn default_mask(
        &self,
        stream: &mut Stream,
        frame: Frame,
        index: usize,
        node: &Node,
        additive: bool,
    ) -> Result<bool, EvalError> {
        let NodeKind::DefaultMask {
            children,
            conditions,
            compensation,
            translation,
            first,
            last,
            translation_bone,
            parameter,
            ..
        } = &node.kind
        else {
            unreachable!("default mask node");
        };
        let mut row = 0;
        for (i, condition) in conditions.iter().enumerate().skip(1) {
            if self.condition(frame, *condition)? {
                row = i;
                break;
            }
        }
        let default_passes = row != 0 && self.condition(frame, conditions[0])?;
        if !self.child(stream, frame, i32::from(children[row]), additive)? {
            return Ok(false);
        }
        if default_passes {
            if stream.push(Op::Push).is_none() {
                return Ok(false);
            }
            if !self.child(stream, frame, i32::from(children[0]), additive)? {
                return Ok(false);
            }
            let Some(pop) = stream.push(Op::Pop(Pop::default())) else {
                return Ok(false);
            };
            if !stream.remove_empty(false) {
                let mut weight = 0.0;
                let mut bone = -1;
                if *translation_bone >= 0 {
                    let mut value = translation[row];
                    if *parameter != 0 {
                        value *= self.scalar(frame, *parameter)?;
                    }
                    if value > BLEND_MIN {
                        weight = value;
                        bone = *translation_bone;
                    }
                }
                *stream.pop_mut(pop) = Pop {
                    mode: 2,
                    mask: Some(MaskRef::Node {
                        program: frame.program,
                        node: index,
                    }),
                    compensation: compensation[row],
                    first: *first,
                    last: *last,
                    translation_bone: bone,
                    translation: weight,
                    ..Pop::default()
                };
            }
        }
        self.common_children(stream, frame, &node.children, additive)
    }

    /// `E61450` with the `A699CE0` category callback.
    fn tag(&self, tags: &[u32], children: &[u8], actual: u64) -> i32 {
        if tags.is_empty() {
            return -1;
        }
        let row = tags
            .iter()
            .position(|&word| {
                let low = u64::from(word & 0x7FFF_FFFF);
                let wanted = if low != 0 {
                    low | 0x0280_0000_0000_0000
                } else {
                    0
                };
                self.inputs
                    .catalog
                    .category_matches(wanted, actual, word & 0x8000_0000 != 0)
            })
            .unwrap_or(tags.len() - 1);
        children.get(row).map_or(-1, |&child| i32::from(child))
    }

    /// `E610F0`; null passes.
    fn condition(&self, frame: Frame, condition: Option<usize>) -> Result<bool, EvalError> {
        let Some(id) = condition else {
            return Ok(true);
        };
        Ok(match &self.compiled.conditions[id] {
            Condition::Scalar {
                value,
                operation,
                parameter,
            } => {
                let d = self.scalar(frame, *parameter)? - value;
                let e = BLEND_MIN;
                match operation {
                    0 => -e < d && d < e,
                    1 => !(-e < d && d < e),
                    2 => d <= -e,
                    3 => d >= e,
                    4 => d < e,
                    5 => d > -e,
                    _ => false,
                }
            }
            Condition::Interval {
                bounds,
                outside,
                parameter,
            } => {
                let p = self.scalar(frame, *parameter)?;
                let (low, high) = if bounds[0] > bounds[1] {
                    (bounds[1], bounds[0])
                } else {
                    (bounds[0], bounds[1])
                };
                if *outside {
                    p < low + SCALAR_EPSILON || p > high - SCALAR_EPSILON
                } else {
                    p > low - SCALAR_EPSILON && p < high + SCALAR_EPSILON
                }
            }
            Condition::Alias {
                alias,
                resolvable,
                invert,
                parameter,
            } => {
                let mut current = self.cell(frame, *parameter)?;
                if current != 0 && *resolvable && !self.alias_exists(current) {
                    current = 0;
                }
                (*alias == current) != *invert
            }
            Condition::Category {
                category,
                exact,
                parameter,
            } => {
                let actual = self.cell(frame, *parameter)?;
                actual != 0
                    && self
                        .inputs
                        .catalog
                        .category_matches(*category, actual, *exact)
            }
            Condition::Composite {
                children,
                operation,
            } => {
                let want = operation & 0xFFFE == 0;
                let mut value = false;
                for child in children.iter().flatten() {
                    value = self.condition(frame, Some(*child))?;
                    if value != want {
                        break;
                    }
                }
                if operation & 1 != 0 { !value } else { value }
            }
            Condition::Constant(byte) => *byte != 0,
            Condition::Boolean { .. } => {
                return Err(EvalError::Failed("compiled Boolean predicate (kind 25)"));
            }
        })
    }

    /// `E620A0`: the common child rows.
    fn common_children(
        &self,
        stream: &mut Stream,
        mut frame: Frame,
        children: &[Child],
        additive: bool,
    ) -> Result<bool, EvalError> {
        let _ = additive;
        for row in children {
            if !stream.preflight() || frame.budget >= self.limit {
                return Ok(true);
            }
            frame.budget += 1;
            if self.node(frame.program, usize::from(row.node)).is_none() {
                continue;
            }
            if stream.last_code(0) == Some(4) && stream.push(Op::Rest { additive }).is_none() {
                return Ok(false);
            }
            if stream.push(Op::Push).is_none() {
                return Ok(true);
            }
            if !self.eval(stream, frame, usize::from(row.node), true)? {
                return Ok(false);
            }
            let Some(pop) = stream.push(Op::Pop(Pop::default())) else {
                return Ok(false);
            };
            if stream.remove_empty(true) {
                continue;
            }
            let mut payload = Pop {
                mode: if row.normal { 3 } else { 0 },
                scalar: 1.0,
                ..Pop::default()
            };
            if row.parameter == 0 {
                payload.alpha = row.scale;
            } else {
                let mut x = self.scalar(frame, row.parameter)?.max(0.0) * row.scale + row.bias;
                let count = row.curve.len();
                if count > 0 {
                    let u = (count - 1) as f32 * x;
                    let mut segment = u as i32;
                    if u < segment as f32 {
                        segment -= 1;
                    }
                    let last = count as i32 - 2;
                    let segment = if segment <= last {
                        segment.max(0)
                    } else {
                        last
                    };
                    let segment =
                        usize::try_from(segment).map_err(|_| EvalError::Failed("curve width"))?;
                    let f = (u - segment as f32).min(1.0);
                    x = (row.curve[segment + 1] - row.curve[segment]) * f + row.curve[segment];
                }
                payload.modifier = row.modifier;
                payload.alpha = native_clamp(x, 0.0, 1.0);
            }
            if row.mask != 0 {
                payload.mask = Some(MaskRef::Program {
                    program: frame.program,
                    index: usize::from(row.mask) - 1,
                });
            }
            payload.scalar = row.scalar_mask;
            *stream.pop_mut(pop) = payload;
        }
        Ok(true)
    }
}

/// `E61630`.
fn quantized(intervals: &[i8], children: &[u8], value: f32) -> i32 {
    if children.is_empty() {
        return -1;
    }
    let v = native_clamp(value * 127.0, -127.0, 127.0) as i32;
    let row = intervals
        .chunks_exact(2)
        .position(|pair| i32::from(pair[0]) <= v && v <= i32::from(pair[1]))
        .unwrap_or(children.len() - 1);
    children.get(row).map_or(-1, |&child| i32::from(child))
}

/// `E617F0`: surviving weights (>= 0.004) renormalized with a refined
/// reciprocal, in authored order.
fn sample_command(
    program: Option<ProgramId>,
    animation: i16,
    pose: i16,
    indices: &[i16],
    weights: &[f32],
) -> Op {
    let program = if animation < 0 && pose < 0 {
        None
    } else {
        program
    };
    let mut sum = 0.0_f32;
    for &w in weights.iter().take(3) {
        if w >= BLEND_MIN {
            sum += w;
        }
    }
    let mut out_indices = [0; 3];
    let mut out_weights = [0.0; 3];
    let mut count = 0;
    let mut pose_row = 0;
    if sum != 0.0 {
        pose_row = if pose >= 0 { pose as u16 + 1 } else { 0 };
        let inverse = 1.0 / sum;
        let r = (2.0 - sum * inverse) * inverse;
        for (&index, &w) in indices.iter().zip(weights).take(3) {
            if w >= BLEND_MIN {
                out_indices[count] = index;
                out_weights[count] = r * w;
                count += 1;
            }
        }
    }
    Op::Sample {
        program,
        animation: if animation >= 0 {
            animation as u16 + 1
        } else {
            0
        },
        pose: pose_row,
        auxiliary: 0,
        weights: out_weights,
        count: count as i16,
        indices: out_indices,
    }
}
