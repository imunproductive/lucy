//! Native primary animation request bank (OW 1.74.104319).
//!
//! Apply VM operations in command-frame order, call `tick` once with command dt,
//! then `rebuild_inputs` before updating the biped/compiled root. Keep record
//! inputs separately: `copy_from` restores a bank into already allocated storage;
//! `RequestInputs` is a small value snapshot, not an implicit previous tick.
//!
//! Asset lookup/category matching belongs to the caller. `ResolvedAlias` and
//! `ResolvedMetadata` contain native resolved values, never guessed defaults.
//! Resource hooks must implement the native metadata reference counts; they are
//! synchronous, and a resource-free caller must prove its metadata has no rows.
//! The second component39 bank (handles6..11), client replication, VM timers and
//! locomotion production are not silently emulated by this primary bank.

pub const CHANNELS: usize = 6;
pub const CHANNEL_CAPACITY: usize = 256;
const EPSILON: f32 = 0.00011920929;
const MIN_TICK: f32 = 0.000011920929;
const MIN_DURATION: f32 = 0.033333335;
const MIN_PRIORITY: i32 = -32768;
const LOOP: u16 = 1;
const REMOVE_AT_END: u16 = 2;
const TIMED: u16 = 4;
const FENCED: u16 = 0x10;
const RESOURCES: u16 = 0x20;
const ALTERNATE_RESOURCE: u16 = 0x2000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestError {
    MissingAlias(u64),
    MissingQueryLength(u64),
    UnsupportedResourceKind(u64),
    UnsupportedAlternateBank(u16),
    InvalidChannel(u16),
    PriorityFence,
    ExclusivePriority,
    Capacity,
}

/// Native signed handle: -1 invalid; low16 FFFF is an admission-fence token,
/// not an ordinary entry. IDs cycle0..32767; generation collisions are native.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestHandle(pub i32);

impl RequestHandle {
    pub const INVALID: Self = Self(-1);

    fn parts(self) -> Result<Option<(usize, u16)>, RequestError> {
        if self.0 < 0 {
            return Ok(None);
        }
        let channel = (self.0 >> 16) as u16;
        if (6..12).contains(&channel) {
            return Err(RequestError::UnsupportedAlternateBank(channel));
        }
        if usize::from(channel) >= CHANNELS {
            return Err(RequestError::InvalidChannel(channel));
        }
        Ok(Some((usize::from(channel), self.0 as u16)))
    }

    fn new(channel: usize, id: u16) -> Self {
        Self(((channel as i32) << 16) | i32::from(id))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AliasKind {
    Animation,
    /// Native resource-kind6; its caller's final flag2000 contract is not
    /// established. StateAnim preparation explicitly rejects it.
    AlternateResource,
    /// Native0C8:022A control operation, not a sampled animation.
    AdmissionFence,
}

/// A proved resolved alias. `None` at the preparation boundary is an error.
#[derive(Clone, Copy, Debug)]
pub struct ResolvedAlias {
    pub kind: AliasKind,
    /// BD19A0/ACA570 model query result. Some(0) is a real native zero length;
    /// None means the caller has not implemented/resolved the query.
    pub query_length_seconds: Option<f32>,
    /// Alias item+120, when present, supplies ACA570's preferred fallback.
    pub record_timing: Option<RecordTiming>,
}

#[derive(Clone, Copy, Debug)]
pub struct RecordTiming {
    pub length_seconds: f32,
    pub tail_seconds: f32,
}

/// One already category-matched metadata+112 row. `excluded` is true if ANY
/// authored condition's A699CE0 result is true, exactly as ACA570/B27B60.
#[derive(Clone, Copy, Debug)]
pub struct ResourceRule {
    pub resource: u64,
    pub release_mode: i32,
    pub excluded: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedMetadata<'a> {
    /// Metadata+136. Only1..=5 override the requested slot (including5).
    pub channel_override: u32,
    /// Metadata+140, in native thirty-Hz units, not a crossfade duration.
    pub duration_adjustment_frames: f32,
    /// ACA570's resolved flags8/10/200/400/800. Clock/resource flags are
    /// constructed here, not ORed into these by the metadata resolver.
    pub flags: u16,
    /// Matching metadata rows remove these aliases across all six lists before
    /// admission, even when their resource release_mode is zero.
    pub conflicting_aliases: &'a [u64],
    pub resource_rules: &'a [ResourceRule],
}

/// Implement B281E0 retain and B28B80 release against the caller's resolved set.
/// release_alias releases ALL metadata rows, including excluded/mode0 rows;
/// true means native metadata/resource context existed and clears flags0x1e0.
/// false is only the proved native missing-context path, not lookup failure.
pub trait RequestResources {
    fn retain(&mut self, resource: u64);
    fn release_alias(&mut self, alias: u64) -> bool;
}

/// Evaluated BD19A0 values. No asset GUID decoding or priority-resource lookup
/// happens in this module. priority is trunc(resource_float*100), before clamp.
#[derive(Clone, Copy, Debug)]
pub struct StateAnimParams {
    pub alias: u64,
    pub category: u64,
    pub priority_resource: u64,
    pub priority: i32,
    pub requested_slot: u32,
    pub speed_scalar: f32,
    pub start: f32,
    pub end: f32,
    pub duration_seconds: f32,
    pub custom_xyz: [f32; 3],
    pub loop_no_timer: bool,
    pub start_is_normalized: bool,
    pub end_is_normalized: bool,
    /// node+344's evaluated boolean is inverted into params+52.
    pub request_flag_1000: bool,
    /// Native m_154DBA91 and m_C4FAB48B, not a state-lifetime override.
    pub stop_parameter: bool,
    pub play_mode: u32,
    /// State+835 (m_2DEAE6A9), independent of loop_no_timer.
    pub suppress_automatic_finish: bool,
    /// Params+58 (node+416); retained for the parent's native output producer.
    pub refresh_outputs: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct StateAnimActivation {
    /// State+840, native elapsed offset in VM milliseconds. Ticking the bank
    /// still uses only the caller's authoritative f32 command dt.
    pub elapsed_ms: i64,
    /// State+834 chooses params+56 rather than params+57.
    pub use_first_stop_mode: bool,
    /// ACB050's proved STU_C3DAECF8 model-type gate.
    pub remove_lower_exclusive: bool,
}

/// Exact B27B60 quantities, useful also for native non-StateAnim callers.
#[derive(Clone, Copy, Debug)]
pub struct PreparedRequest {
    pub alias: u64,
    pub category: u64,
    pub priority_resource: u64,
    pub channel: usize,
    pub priority: i32,
    pub flags: u16,
    pub rate: f32,
    pub phase: f32,
    pub endpoint: f32,
    pub custom_xyz: [f32; 3],
    pub exclusive: bool,
    pub remove_lower_exclusive: bool,
    pub admission_fence: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PlaybackLifetime {
    pub duration_seconds: f32,
    pub stop_mode: bool,
    pub near_end_delay_ms: i64,
    pub loop_no_timer: bool,
    pub suppress_automatic_finish: bool,
}

/// A VM origin retains this separately from the bank entry. A state can end
/// while its ordinary bank record deliberately remains alive.
#[derive(Clone, Copy, Debug)]
pub struct StateAnimPlayback {
    pub handle: RequestHandle,
    pub lifetime: PlaybackLifetime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimerPlan {
    pub remaining_ms: i64,
    pub post_timer_one: bool,
    pub post_finish: bool,
    pub play: bool,
}

impl PlaybackLifetime {
    /// BD1E70. The VM owns posting these native events, not the request bank.
    pub fn timer_plan(self, elapsed_ms: i64) -> TimerPlan {
        if self.loop_no_timer {
            return TimerPlan {
                remaining_ms: 0,
                post_timer_one: false,
                post_finish: false,
                play: true,
            };
        }
        let remaining_ms = rounded_ms(self.duration_seconds) - elapsed_ms;
        TimerPlan {
            remaining_ms,
            post_timer_one: true,
            post_finish: !self.suppress_automatic_finish,
            play: remaining_ms > 0 || self.suppress_automatic_finish,
        }
    }

    /// BD6BB0: elapsed here is since state+560, NOT since the most recent
    /// replay/update. Positive near-end delay is compared in VM milliseconds.
    pub fn leave_to_finish(self, elapsed_since_activation_ms: i64) -> bool {
        self.stop_mode
            || (self.near_end_delay_ms > 0 && elapsed_since_activation_ms >= self.near_end_delay_ms)
    }
}

fn rounded_ms(seconds: f32) -> i64 {
    let ms = seconds * 1000.0;
    (if ms >= 0.0 { ms + 0.5 } else { ms - 0.5 }) as i64
}

fn reciprocal(value: f32) -> f32 {
    let estimate = lucy_simd::reciprocal_estimate(value);
    (2.0 - value * estimate) * estimate
}

/// BD19A0 -> BD5810 -> ACA570. Metadata absence is legal only after successful
/// alias resolution; unresolved aliases/length queries are explicit errors.
/// `metadata=None` is the native resolved item with a null metadata+136.
pub fn prepare_state_anim(
    params: StateAnimParams,
    activation: StateAnimActivation,
    alias: Option<ResolvedAlias>,
    metadata: Option<ResolvedMetadata<'_>>,
) -> Result<(PreparedRequest, PlaybackLifetime), RequestError> {
    let alias = alias.ok_or(RequestError::MissingAlias(params.alias))?;
    if alias.kind == AliasKind::AlternateResource {
        return Err(RequestError::UnsupportedResourceKind(params.alias));
    }
    let mut duration = params.duration_seconds;
    if duration < EPSILON && alias.kind == AliasKind::Animation {
        let length = alias
            .query_length_seconds
            .ok_or(RequestError::MissingQueryLength(params.alias))?;
        if length > 0.0 {
            duration = length * params.speed_scalar;
        }
    }
    let stop_mode = if activation.use_first_stop_mode {
        params.play_mode != 0 || params.stop_parameter
    } else {
        params.play_mode == 1
    };
    let mut elapsed = (activation.elapsed_ms as f32 * 0.001).max(0.0);
    let inverse_duration = if duration <= EPSILON {
        1.0
    } else {
        reciprocal(duration)
    };
    let start = params.start.max(0.0);
    let position = if params.start_is_normalized {
        elapsed * inverse_duration + start
    } else {
        (start + elapsed) * inverse_duration
    };
    let phase = if params.loop_no_timer {
        elapsed = 0.0;
        wrap_sample_position(position)
    } else {
        position.min(1.0)
    };
    let endpoint = if params.end > EPSILON {
        (if params.end_is_normalized {
            params.end
        } else {
            params.end * inverse_duration
        })
        .min(1.0)
    } else {
        1.0
    };
    let mut channel = if params.requested_slot <= 5 {
        params.requested_slot as usize
    } else {
        0
    };
    let exclusive = stop_mode || (!params.loop_no_timer && !params.suppress_automatic_finish);
    let mut flags = if params.request_flag_1000 { 0x1000 } else { 0 };
    let mut request_duration = if duration > 0.0 {
        (duration - elapsed).max(MIN_DURATION)
    } else {
        0.0
    };
    let mut rate = 1.0;
    // BD5810 puts speedScalar in request+24, not normalized rate. ACA570 only
    // consumes that value as a multiplier when request duration is absent.
    if alias.kind == AliasKind::Animation {
        if request_duration <= EPSILON {
            if params.speed_scalar > EPSILON {
                rate = params.speed_scalar;
            }
            request_duration = if let Some(record) = alias.record_timing {
                record.length_seconds
            } else {
                alias
                    .query_length_seconds
                    .ok_or(RequestError::MissingQueryLength(params.alias))?
            }
            .max(0.1);
        }
        if let Some(metadata) = metadata {
            if (1..=5).contains(&metadata.channel_override) {
                channel = metadata.channel_override as usize;
            }
            if metadata.duration_adjustment_frames.abs() > f32::from_bits(0x3b83_126f) {
                request_duration = (request_duration
                    + (metadata.duration_adjustment_frames * MIN_DURATION)
                        .min(request_duration.max(1.0)))
                .max(MIN_DURATION);
            }
            flags |= metadata.flags;
        }
    }
    if !stop_mode && params.loop_no_timer {
        flags |= LOOP;
    }
    // BD5810 always sets request byte54, including held states.
    flags |= REMOVE_AT_END;
    let mut rate_phase = 0.0;
    let mut rate_endpoint = 1.0;
    if request_duration > EPSILON {
        let tail = if duration > 0.0 {
            alias.record_timing.map_or(0.0, |record| {
                record.tail_seconds.min(request_duration * 0.5).max(0.0)
            })
        } else {
            0.0
        };
        if tail > EPSILON {
            request_duration -= tail;
        }
        flags |= TIMED;
        rate *= reciprocal(request_duration);
        // BD5810 supplies normalized start/end bytes51/52=true.
        rate_phase = phase.clamp(0.0, 1.0);
        rate_endpoint = endpoint.clamp(0.0, 1.0);
    }
    let lifetime = PlaybackLifetime {
        duration_seconds: duration,
        stop_mode,
        near_end_delay_ms: if duration > 0.0
            && !params.loop_no_timer
            && !params.suppress_automatic_finish
        {
            rounded_ms(duration - MIN_DURATION).max(0)
        } else {
            0
        },
        loop_no_timer: params.loop_no_timer,
        suppress_automatic_finish: params.suppress_automatic_finish,
    };
    Ok((
        PreparedRequest {
            alias: params.alias,
            category: params.category,
            priority_resource: params.priority_resource,
            channel,
            priority: params.priority.clamp(MIN_PRIORITY, 32767),
            flags,
            rate,
            phase: rate_phase,
            endpoint: rate_endpoint,
            custom_xyz: params.custom_xyz.map(|value| value.clamp(-32.0, 32.0)),
            exclusive,
            remove_lower_exclusive: activation.remove_lower_exclusive,
            admission_fence: alias.kind == AliasKind::AdmissionFence,
        },
        lifetime,
    ))
}

/// B1B8D0/B1B930: unsigned frame comparison, FFFFFFFF absent timestamp, and
/// TWO f32 divisions. Do not replace with delta*quantum/1e6 or assume16ms.
pub fn command_frame_seconds(current: u32, timestamp: u32, quantum_us: u64) -> f32 {
    let frames = if timestamp == u32::MAX {
        current
    } else if current < timestamp {
        return 0.0;
    } else {
        current - timestamp
    };
    let mut quantum = (quantum_us as i64) as f32;
    if (quantum_us as i64) < 0 {
        quantum += 1.8446744e19;
    }
    frames as f32 / (1000000.0 / quantum)
}

/// Native BD5810/AC8970 exponent-bit reduction, not `%1` or double modulo.
/// This function deliberately preserves native negative integer ->1 behavior.
pub fn wrap_sample_position(position: f32) -> f32 {
    let sign = if position < 0.0 { -1.0 } else { 1.0 };
    let mut value = sign * position + 1.0;
    let exponent = ((value.to_bits() >> 23) as u8).wrapping_sub(127) as i8;
    if exponent > 0 {
        value =
            f32::from_bits((value.to_bits().wrapping_shl(exponent as u32) & 0x7fffff) | 0x3f800000);
    }
    let value = (value - 1.0) * sign;
    if position < 0.0 { value + 1.0 } else { value }
}

/// Use the emitted sample record's own loop flag, not the request loop flag.
pub fn sample_position(phase: f32, sample_loops: bool) -> f32 {
    if sample_loops {
        wrap_sample_position(phase)
    } else {
        phase.clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChannelInput {
    pub alias: u64,
    pub category: u64,
    /// Native normalized clock, NOT a blend weight. Large dt may leave a loop
    /// above1 because B28640 subtracts the endpoint only once.
    pub phase: f32,
    pub custom_xyz: [f32; 3],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RequestInputs {
    pub channels: [ChannelInput; CHANNELS],
    pub flags: u16,
}

impl RequestInputs {
    /// The six request rows of B1CD30, plus its alias-derived key33. Other
    /// defaults/biped getters remain with the parent; no custom-Z key exists.
    pub fn parameter_bits(&self, key: u32) -> Option<u64> {
        const ALIASES: [u32; CHANNELS] = [31, 32, 101, 145, 445, 508];
        const CATEGORIES: [u32; CHANNELS] = [195, 196, 198, 197, 450, 506];
        const PHASES: [u32; CHANNELS] = [46, 47, 102, 146, 448, 510];
        const X: [u32; CHANNELS] = [1427, 1431, 1430, 1432, 1428, 1429];
        const Y: [u32; CHANNELS] = [1821, 1825, 1824, 1826, 1822, 1823];
        if key == 33 {
            return Some(if self.channels[1].alias != 0 {
                0x0280000000000007
            } else if self.channels[2].alias != 0 {
                0x028000000000003f
            } else {
                0
            });
        }
        for (index, row) in self.channels.iter().enumerate() {
            if key == ALIASES[index] {
                return Some(row.alias);
            }
            if key == CATEGORIES[index] {
                return Some(row.category);
            }
            if key == PHASES[index] {
                return Some(u64::from(row.phase.to_bits()));
            }
            if key == X[index] {
                return Some(u64::from(row.custom_xyz[0].to_bits()));
            }
            if key == Y[index] {
                return Some(u64::from(row.custom_xyz[1].to_bits()));
            }
        }
        None
    }
}

/// Exposes record quantities independently of the selected input-row snapshot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RequestRecord {
    pub flags: u16,
    pub id: u16,
    pub alias: u64,
    pub category: u64,
    pub priority_resource: u64,
    pub priority: i32,
    pub linked_handle: RequestHandle,
    pub rate: f32,
    pub phase: f32,
    pub endpoint: f32,
    pub pause_remaining: f32,
    pub pause_elapsed: f32,
    pub pause_debt: f32,
    pub pause_anchor: f32,
    pub pause_rate_multiplier: f32,
    pub custom_xyz: [f32; 3],
}

impl RequestRecord {
    fn new(request: PreparedRequest, id: u16) -> Self {
        Self {
            flags: request.flags,
            id,
            alias: request.alias,
            category: request.category,
            priority_resource: request.priority_resource,
            priority: request.priority,
            linked_handle: RequestHandle::INVALID,
            rate: request.rate,
            phase: request.phase,
            endpoint: request.endpoint,
            pause_remaining: 0.0,
            pause_elapsed: 0.0,
            pause_debt: 0.0,
            pause_anchor: f32::MAX,
            // B27AD0 initializes+48 to zero, not1.
            pause_rate_multiplier: 0.0,
            custom_xyz: request.custom_xyz,
        }
    }

    fn release(&mut self, resources: &mut impl RequestResources) {
        if self.flags & RESOURCES != 0 && resources.release_alias(self.alias) {
            self.flags &= !0x1e0;
        }
    }

    fn tick_pause(&mut self, dt: f32) {
        if self.pause_anchor == f32::MAX || self.pause_elapsed < self.pause_remaining {
            self.phase += (dt * self.pause_rate_multiplier) * self.rate;
            if self.pause_anchor != f32::MAX {
                self.pause_anchor = self.phase;
            }
            self.pause_remaining -= dt;
            self.pause_elapsed += (1.0 - self.pause_rate_multiplier) * dt;
        } else {
            self.pause_elapsed += dt;
            self.pause_remaining -= dt;
            let total = self.pause_elapsed + self.pause_remaining;
            let u = ((self.pause_elapsed + self.pause_elapsed) / total - 1.0).clamp(0.0, 1.0);
            // Native adds/subtracts the anchor before multiplying u^2.
            self.phase = (((total * self.rate + self.pause_anchor) - self.pause_anchor) * (u * u))
                + self.pause_anchor;
        }
        let previous = self.pause_debt;
        self.pause_debt = (previous - (dt + dt)).max(0.0);
        self.phase += (previous - self.pause_debt) * self.rate;
    }
}

struct Channel {
    entries: Vec<RequestRecord>,
    /// The client render path's hold, not a native bank field: the last
    /// request that ran to its end and left by remove-at-end, until another
    /// request starts on the channel ([`RequestBank::render_inputs`]).
    finished: Option<ChannelInput>,
    retained_phase: f32,
    exclusive_priority: i32,
    priority_fence: i32,
    last_id: i16,
}

impl Channel {
    fn new() -> Self {
        Self {
            entries: Vec::with_capacity(CHANNEL_CAPACITY),
            finished: None,
            retained_phase: 0.0,
            exclusive_priority: MIN_PRIORITY,
            priority_fence: MIN_PRIORITY,
            last_id: -1,
        }
    }

    fn next_id(&mut self) -> u16 {
        self.last_id = self.last_id.wrapping_add(1);
        if self.last_id < 0 {
            self.last_id = 0;
        }
        self.last_id as u16
    }

    fn remove(&mut self, index: usize, resources: &mut impl RequestResources) -> RequestRecord {
        self.entries[index].release(resources);
        // B28370/B26F80 shifts the tail; swap_remove changes native ties.
        let removed = self.entries.remove(index);
        if self.entries.is_empty() {
            self.exclusive_priority = MIN_PRIORITY;
        }
        removed
    }

    fn tick(&mut self, dt: f32, resources: &mut impl RequestResources) {
        let mut retain_phase = true;
        let mut removed_any = false;
        for index in (0..self.entries.len()).rev() {
            let entry = &mut self.entries[index];
            if entry.alias == 0 || entry.flags & TIMED == 0 {
                continue;
            }
            if entry.pause_remaining > 0.0 && entry.pause_remaining - dt <= 0.0 {
                entry.pause_remaining = 0.0;
                entry.pause_elapsed = (if entry.pause_anchor == f32::MAX {
                    entry.pause_elapsed
                } else {
                    0.0
                }) + entry.pause_debt;
                entry.pause_anchor = f32::MAX;
                entry.pause_debt = 0.0;
            }
            let mut remove = false;
            if entry.pause_remaining > 0.0 {
                // Pause branch deliberately skips all endpoint tests this tick.
                entry.tick_pause(dt);
            } else {
                let previous = entry.pause_elapsed;
                entry.pause_elapsed = (previous - (dt + dt)).max(0.0);
                entry.phase += ((previous - entry.pause_elapsed) + dt) * entry.rate;
                if entry.flags & LOOP != 0 {
                    if entry.phase >= entry.endpoint {
                        entry.phase -= entry.endpoint;
                    }
                } else {
                    if (entry.flags & 0x40 != 0 && entry.phase >= entry.endpoint * 0.5)
                        || (entry.flags & 0x80 != 0
                            && entry.phase >= entry.endpoint * f32::from_bits(0x3ea8_f5c3))
                        || (entry.flags & 0x100 != 0 && entry.phase >= entry.endpoint * 0.25)
                    {
                        entry.release(resources);
                    }
                    if entry.phase >= entry.endpoint {
                        if entry.flags & REMOVE_AT_END != 0 {
                            remove = true;
                        } else {
                            entry.phase = entry.endpoint;
                        }
                    }
                }
            }
            let phase = if remove {
                let removed = self.remove(index, resources);
                removed_any = true;
                if removed.alias != 0 && removed.flags & ALTERNATE_RESOURCE == 0 {
                    self.finished = Some(ChannelInput {
                        alias: removed.alias,
                        category: removed.category,
                        phase: removed.phase,
                        custom_xyz: removed.custom_xyz,
                    });
                }
                // Native reads the pointer AFTER tail-shifting; for the old
                // last slot its bytes still contain the removed record.
                self.entries
                    .get(index)
                    .map_or(removed.phase, |entry| entry.phase)
            } else {
                self.entries[index].phase
            };
            if retain_phase {
                self.retained_phase = phase;
                retain_phase = false;
            }
        }
        if removed_any {
            native_sort(&mut self.entries);
        }
    }
}

pub struct RequestBank {
    channels: [Channel; CHANNELS],
    inputs: RequestInputs,
}

impl Default for RequestBank {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestBank {
    /// Six bounded buffers allocate once. No tick, selection or restore allocates.
    pub fn new() -> Self {
        Self {
            channels: std::array::from_fn(|_| Channel::new()),
            inputs: RequestInputs::default(),
        }
    }

    /// Restore an explicitly retained command-frame bank; never interpret this
    /// as an automatic previous-render snapshot. Caller restores resource counts
    /// alongside the bank, so this operation intentionally invokes no hooks.
    pub fn copy_from(&mut self, source: &Self) {
        for (target, source) in self.channels.iter_mut().zip(&source.channels) {
            target.entries.clear();
            target.entries.extend_from_slice(&source.entries);
            target.retained_phase = source.retained_phase;
            target.exclusive_priority = source.exclusive_priority;
            target.priority_fence = source.priority_fence;
            target.last_id = source.last_id;
        }
        self.inputs = source.inputs;
    }

    /// BD5810 replaces the state handle AFTER admission. Even a rejected new
    /// request stops the old handle according to its OLD lifetime/stop mode.
    pub fn replace_state_anim(
        &mut self,
        playback: &mut Option<StateAnimPlayback>,
        request: PreparedRequest,
        lifetime: PlaybackLifetime,
        elapsed_since_previous_activation_ms: i64,
        metadata: Option<ResolvedMetadata<'_>>,
        resources: &mut impl RequestResources,
    ) -> Result<RequestHandle, RequestError> {
        let result = self.start_or_update(request, metadata, resources);
        let next = result.unwrap_or(RequestHandle::INVALID);
        if let Some(previous) = *playback {
            if previous.handle != next {
                self.end(
                    previous.handle,
                    previous
                        .lifetime
                        .leave_to_finish(elapsed_since_previous_activation_ms),
                    resources,
                )?;
            }
        }
        *playback = result
            .ok()
            .map(|handle| StateAnimPlayback { handle, lifetime });
        result
    }

    /// BD6BB0 clears state ownership, not necessarily the ordinary request.
    pub fn finish_state_anim(
        &mut self,
        playback: &mut Option<StateAnimPlayback>,
        elapsed_since_activation_ms: i64,
        resources: &mut impl RequestResources,
    ) -> Result<bool, RequestError> {
        let Some(previous) = *playback else {
            return Ok(false);
        };
        let result = self.end(
            previous.handle,
            previous
                .lifetime
                .leave_to_finish(elapsed_since_activation_ms),
            resources,
        );
        if result.is_ok() {
            *playback = None;
        }
        result
    }

    /// ACA570/B27B60. An update is another admission with alias/category/flags
    /// reuse, not a state-id overwrite. Reused entries keep their pause state.
    #[expect(
        clippy::assign_op_pattern,
        reason = "B27B60 preserves remainder-before-retained-rate MULSS operand order"
    )]
    pub fn start_or_update(
        &mut self,
        request: PreparedRequest,
        metadata: Option<ResolvedMetadata<'_>>,
        resources: &mut impl RequestResources,
    ) -> Result<RequestHandle, RequestError> {
        if request.channel >= CHANNELS {
            return Err(RequestError::InvalidChannel(request.channel as u16));
        }
        if request.admission_fence {
            if request.remove_lower_exclusive {
                self.remove_lower(request.channel, request.priority, resources);
            }
            return Ok(self.raise_fence(request.channel, request.priority, resources));
        }
        if let Some(metadata) = metadata {
            for alias in metadata.conflicting_aliases {
                for channel in &mut self.channels {
                    // Native removes via B28440 and resorts after EVERY removal.
                    let mut index = channel.entries.len();
                    while index > 0 {
                        index -= 1;
                        if channel.entries[index].alias == *alias {
                            channel.remove(index, resources);
                            native_sort(&mut channel.entries);
                        }
                    }
                }
            }
        }
        if request.exclusive && request.remove_lower_exclusive {
            self.remove_lower(request.channel, request.priority, resources);
        }
        let channel = &mut self.channels[request.channel];
        if request.flags & FENCED != 0 && request.priority < channel.priority_fence {
            return Err(RequestError::PriorityFence);
        }
        if !channel.entries.is_empty() && request.priority < channel.exclusive_priority {
            return Err(RequestError::ExclusivePriority);
        }
        let remove_lower = !channel.entries.is_empty()
            && request.exclusive
            && request.priority > channel.exclusive_priority;
        let reused = if remove_lower {
            for index in (0..channel.entries.len()).rev() {
                if channel.entries[index].priority < request.priority {
                    channel.remove(index, resources);
                }
            }
            None
        } else {
            channel.entries.iter().position(|entry| {
                entry.alias == request.alias
                    && entry.category as u32 == request.category as u32
                    && entry.flags == request.flags
            })
        };
        if request.exclusive {
            channel.exclusive_priority = request.priority;
        }
        if reused.is_none() && channel.entries.len() == CHANNEL_CAPACITY {
            return Err(RequestError::Capacity);
        }
        let id = channel.next_id();
        channel.finished = None;
        let index = if let Some(index) = reused {
            index
        } else {
            channel.entries.push(RequestRecord::new(request, id));
            let index = channel.entries.len() - 1;
            if let Some(metadata) = metadata {
                for rule in metadata.resource_rules {
                    if !rule.excluded && rule.release_mode >= 1 {
                        channel.entries[index].flags |= RESOURCES
                            | match rule.release_mode {
                                2 => 0x40,
                                3 => 0x80,
                                4 => 0x100,
                                _ => 0,
                            };
                        resources.retain(rule.resource);
                    }
                }
            }
            index
        };
        let entry = &mut channel.entries[index];
        // Native writes the supplied priority at the end even after its earlier
        // max(old,new) write on the reuse path.
        entry.id = id;
        entry.priority = request.priority;
        entry.priority_resource = request.priority_resource;
        entry.rate = request.rate;
        entry.phase = request.phase;
        entry.endpoint = request.endpoint;
        entry.custom_xyz = request.custom_xyz;
        if request.flags & LOOP == 0
            && request.phase > EPSILON
            && request.phase < f32::from_bits(0x3f7f_f830)
        {
            entry.rate = (1.0 - request.phase) * entry.rate;
        }
        entry.linked_handle = RequestHandle::INVALID;
        channel.retained_phase = request.phase;
        native_sort(&mut channel.entries);
        Ok(RequestHandle::new(request.channel, id))
    }

    fn remove_lower(
        &mut self,
        channel: usize,
        priority: i32,
        resources: &mut impl RequestResources,
    ) {
        let channel = &mut self.channels[channel];
        let mut index = channel.entries.len();
        while index > 0 {
            index -= 1;
            if priority > channel.entries[index].priority {
                channel.remove(index, resources);
                native_sort(&mut channel.entries);
            }
        }
    }

    /// ACA080/B28350: remove flag10 entries only when raising beyond BOTH
    /// fences; then monotonically raise+216 and return channel:FFFF.
    pub fn raise_fence(
        &mut self,
        channel: usize,
        priority: i32,
        resources: &mut impl RequestResources,
    ) -> RequestHandle {
        assert!(channel < CHANNELS);
        let list = &mut self.channels[channel];
        if priority > list.priority_fence && list.exclusive_priority <= priority {
            let mut index = list.entries.len();
            while index > 0 {
                index -= 1;
                if list.entries[index].flags & FENCED != 0 {
                    list.remove(index, resources);
                    native_sort(&mut list.entries);
                }
            }
        }
        list.priority_fence = list.priority_fence.max(priority);
        RequestHandle::new(channel, u16::MAX)
    }

    /// BD1480/AC88E0/B28440. `leave_to_finish=true` does NOTHING to ordinary
    /// entries; a FFFF sentinel only resets+216 and never removes a real entry.
    pub fn end(
        &mut self,
        handle: RequestHandle,
        leave_to_finish: bool,
        resources: &mut impl RequestResources,
    ) -> Result<bool, RequestError> {
        let Some((channel, id)) = handle.parts()? else {
            return Ok(false);
        };
        if leave_to_finish && id != u16::MAX {
            return Ok(false);
        }
        let channel = &mut self.channels[channel];
        if id == u16::MAX {
            channel.priority_fence = MIN_PRIORITY;
            return Ok(true);
        }
        let Some(index) = channel.entries.iter().position(|entry| entry.id == id) else {
            return Ok(false);
        };
        channel.remove(index, resources);
        native_sort(&mut channel.entries);
        Ok(true)
    }

    pub fn record(&self, handle: RequestHandle) -> Result<Option<&RequestRecord>, RequestError> {
        let Some((channel, id)) = handle.parts()? else {
            return Ok(None);
        };
        Ok(self.channels[channel]
            .entries
            .iter()
            .find(|entry| entry.id == id))
    }

    /// ACA450/B282D0. A primary record with linked_handle>=0 requires the
    /// component39 alternate bank; report that boundary instead of losing it.
    pub fn pause(
        &mut self,
        handle: RequestHandle,
        duration: f32,
        anchored: bool,
        rate_multiplier: f32,
    ) -> Result<bool, RequestError> {
        let Some((channel, id)) = handle.parts()? else {
            return Ok(false);
        };
        let Some(entry) = self.channels[channel]
            .entries
            .iter_mut()
            .find(|entry| entry.id == id)
        else {
            return Ok(false);
        };
        if entry.linked_handle.0 >= 0 {
            return Err(RequestError::UnsupportedAlternateBank(
                (entry.linked_handle.0 >> 16) as u16,
            ));
        }
        entry.pause_remaining = duration;
        entry.pause_anchor = if anchored { entry.phase } else { f32::MAX };
        entry.pause_rate_multiplier = rate_multiplier;
        if entry.pause_elapsed > 0.0 {
            entry.pause_debt += entry.pause_elapsed;
        }
        entry.pause_elapsed = 0.0;
        Ok(true)
    }

    /// ACB6A0: skipped for component flags+96 bit0 or dt below MIN_TICK.
    /// All eligible entries tick, including those hidden by higher priority.
    pub fn tick(
        &mut self,
        dt_seconds: f32,
        component_paused: bool,
        resources: &mut impl RequestResources,
    ) {
        if !component_paused && dt_seconds >= MIN_TICK {
            for channel in &mut self.channels {
                channel.tick(dt_seconds, resources);
            }
        }
    }

    /// The native rows of the last [`Self::rebuild_inputs`] (also the base of
    /// [`Self::render_inputs`], which patches a copy).
    pub fn inputs(&self) -> &RequestInputs {
        &self.inputs
    }

    /// ACB8F0/B28160/B1D3A0. Empty alias is zero, customXYZ clears, but the
    /// prior category remains and phase comes from list+208.
    pub fn rebuild_inputs(&mut self) -> &RequestInputs {
        self.inputs.flags = 0;
        for (channel, row) in self.channels.iter().zip(&mut self.inputs.channels) {
            if let Some(entry) = channel
                .entries
                .iter()
                .rev()
                .find(|entry| entry.alias != 0 && entry.flags & ALTERNATE_RESOURCE == 0)
            {
                row.alias = entry.alias;
                row.category = entry.category;
                row.phase = entry.phase;
                row.custom_xyz = entry.custom_xyz;
                self.inputs.flags |= entry.flags;
            } else {
                row.alias = 0;
                row.phase = channel.retained_phase;
                row.custom_xyz = [0.0; 3];
            }
        }
        &self.inputs
    }
}

impl RequestBank {
    /// The rows the client's render animation shows, a stand-in until its
    /// rule is proved (`LiveHeroPoseIntegration.md`): [`Self::rebuild_inputs`]
    /// (the native `ACB8F0` rows, which clear a channel whose request ran to
    /// its end), except that such a channel keeps showing that last request
    /// at its final phase, until another request starts there, when `holds`
    /// its alias (a static pose: nothing in it finishes). The client keeps
    /// Reinhardt's shield up (`01B6`, a static pose) for the whole hold this
    /// way, while its own bank empties 0.2 s after the raise; after the
    /// lower (`01B7`, a clip) it shows the idle arm again.
    pub fn render_inputs(&mut self, holds: impl Fn(u64) -> bool) -> RequestInputs {
        let mut inputs = *self.rebuild_inputs();
        for (channel, row) in self.channels.iter().zip(&mut inputs.channels) {
            if row.alias == 0
                && let Some(finished) = channel.finished
                && holds(finished.alias)
            {
                *row = finished;
            }
        }
        inputs
    }
}

/// B27280: median-of-three quick partitions for >30 entries, followed by a
/// first31 minimum-sentinel swap and strict insertion sort. Even short lists
/// are NOT stable: the sentinel swap can reverse equal-priority requests.
fn native_sort(entries: &mut [RequestRecord]) {
    let count = entries.len();
    if count <= 1 {
        return;
    }
    if count > 30 {
        // Always process the smaller partition first; 256 entries need at most
        // eight pending partitions. Stack storage is independent of frame data.
        let mut stack = [(0isize, 0isize); 8];
        let mut depth = 0;
        let mut low = 0isize;
        let mut high = count as isize - 1;
        loop {
            let mut pivot = low + ((high - low) >> 1);
            if entries[pivot as usize].priority < entries[low as usize].priority {
                entries.swap(pivot as usize, low as usize);
            }
            if entries[high as usize].priority < entries[pivot as usize].priority {
                entries.swap(pivot as usize, high as usize);
            }
            if entries[pivot as usize].priority < entries[low as usize].priority {
                entries.swap(pivot as usize, low as usize);
            }
            let mut left = low + 1;
            let mut right = high - 1;
            loop {
                let priority = entries[pivot as usize].priority;
                while priority >= entries[left as usize].priority {
                    if left >= count as isize - 1 {
                        break;
                    }
                    left += 1;
                }
                while entries[right as usize].priority >= priority {
                    if right <= 0 {
                        break;
                    }
                    right -= 1;
                }
                if left < right {
                    entries.swap(left as usize, right as usize);
                    if pivot == left {
                        pivot = right;
                    } else if pivot == right {
                        pivot = left;
                    }
                    left += 1;
                    right -= 1;
                } else if left == right {
                    left += 1;
                    right -= 1;
                }
                if left > right {
                    break;
                }
            }
            let left_span = right - low;
            let right_span = high - left;
            if left_span > 30 {
                if right_span > 30 {
                    if left_span > right_span {
                        stack[depth] = (low, right);
                        depth += 1;
                        low = left;
                    } else {
                        stack[depth] = (left, high);
                        depth += 1;
                        high = right;
                    }
                } else {
                    high = right;
                }
            } else if right_span > 30 {
                low = left;
            } else {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                (low, high) = stack[depth];
            }
        }
    }
    let mut minimum = 0;
    for index in 1..=30.min(count - 1) {
        if entries[index].priority < entries[minimum].priority {
            minimum = index;
        }
    }
    entries.swap(0, minimum);
    for index in 1..count {
        let entry = entries[index];
        let mut destination = index;
        while entry.priority < entries[destination - 1].priority {
            entries[destination] = entries[destination - 1];
            destination -= 1;
        }
        entries[destination] = entry;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Resources {
        retains: usize,
        releases: usize,
    }
    impl RequestResources for Resources {
        fn retain(&mut self, _: u64) {
            self.retains += 1;
        }
        fn release_alias(&mut self, _: u64) -> bool {
            self.releases += 1;
            true
        }
    }

    fn request(alias: u64, priority: i32) -> PreparedRequest {
        PreparedRequest {
            alias,
            category: 9,
            priority_resource: 7,
            channel: 1,
            priority,
            flags: TIMED,
            rate: 1.0,
            phase: 0.0,
            endpoint: 1.0,
            custom_xyz: [2.0, 3.0, 4.0],
            exclusive: false,
            remove_lower_exclusive: false,
            admission_fence: false,
        }
    }

    #[test]
    fn native_priority_sentinel_swap_is_not_stable() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        bank.start_or_update(request(1, 2), None, &mut resources)
            .unwrap();
        bank.start_or_update(request(2, 2), None, &mut resources)
            .unwrap();
        assert_eq!(bank.rebuild_inputs().channels[1].alias, 2);
        bank.start_or_update(request(3, 1), None, &mut resources)
            .unwrap();
        assert_eq!(bank.rebuild_inputs().channels[1].alias, 1);
        assert_eq!(
            bank.channels[1]
                .entries
                .iter()
                .map(|entry| entry.alias)
                .collect::<Vec<_>>(),
            [3, 2, 1]
        );
    }

    #[test]
    fn native_quick_partition_preserves_its_exact_ties() {
        let mut entries: Vec<_> = (1..=32)
            .map(|alias| {
                RequestRecord::new(
                    request(alias, if alias == 32 { 1 } else { 2 }),
                    alias as u16,
                )
            })
            .collect();
        native_sort(&mut entries);
        assert_eq!(entries[0].alias, 32);
        assert_eq!(entries[15].alias, 1);
        assert_eq!(entries[31].alias, 16);
        assert_eq!(entries[14].alias, 15);
        assert_eq!(entries[16].alias, 17);
    }

    #[test]
    fn exclusive_admission_and_fence_sentinel_are_independent() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let mut value = request(1, 10);
        value.exclusive = true;
        let handle = bank.start_or_update(value, None, &mut resources).unwrap();
        assert_eq!(
            bank.start_or_update(request(2, 9), None, &mut resources),
            Err(RequestError::ExclusivePriority)
        );
        let token = bank.raise_fence(1, 11, &mut resources);
        let mut fenced = request(3, 10);
        fenced.flags |= FENCED;
        assert_eq!(
            bank.start_or_update(fenced, None, &mut resources),
            Err(RequestError::PriorityFence)
        );
        assert!(bank.end(token, true, &mut resources).unwrap());
        assert!(bank.record(handle).unwrap().is_some());
        assert!(!bank.end(handle, true, &mut resources).unwrap());
        assert!(bank.end(handle, false, &mut resources).unwrap());
    }

    #[test]
    fn identifiers_start_zero_wrap_and_reuse_replaces_handle() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let first = bank
            .start_or_update(request(1, 0), None, &mut resources)
            .unwrap();
        assert_eq!(first, RequestHandle(1 << 16));
        bank.channels[1].last_id = 32766;
        let last = bank
            .start_or_update(request(1, 0), None, &mut resources)
            .unwrap();
        assert_eq!(last.0 as u16, 32767);
        assert!(bank.record(first).unwrap().is_none());
        let wrapped = bank
            .start_or_update(request(1, 0), None, &mut resources)
            .unwrap();
        assert_eq!(wrapped, first);
        assert_eq!(bank.channels[1].entries.len(), 1);
    }

    #[test]
    fn hidden_clocks_advance_and_empty_rows_retain_category_phase() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let low = bank
            .start_or_update(request(1, 1), None, &mut resources)
            .unwrap();
        let mut high = request(2, 2);
        high.flags |= REMOVE_AT_END;
        high.endpoint = 0.25;
        bank.start_or_update(high, None, &mut resources).unwrap();
        bank.tick(0.25, false, &mut resources);
        assert_eq!(bank.record(low).unwrap().unwrap().phase, 0.25);
        assert_eq!(bank.rebuild_inputs().channels[1].alias, 1);
        bank.end(low, false, &mut resources).unwrap();
        let inputs = *bank.rebuild_inputs();
        assert_eq!(
            inputs.channels[1],
            ChannelInput {
                alias: 0,
                category: 9,
                phase: 0.25,
                custom_xyz: [0.0; 3]
            }
        );
        assert_eq!(
            inputs.parameter_bits(47),
            Some(u64::from(0.25f32.to_bits()))
        );
    }

    #[test]
    fn pause_debt_recovery_and_component_pause_are_native_clocks() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let handle = bank
            .start_or_update(request(1, 0), None, &mut resources)
            .unwrap();
        bank.pause(handle, 0.5, false, 0.0).unwrap();
        bank.tick(0.125, false, &mut resources);
        assert_eq!(bank.record(handle).unwrap().unwrap().phase, 0.0);
        assert_eq!(bank.record(handle).unwrap().unwrap().pause_elapsed, 0.125);
        bank.tick(0.125, true, &mut resources);
        assert_eq!(bank.record(handle).unwrap().unwrap().pause_remaining, 0.375);
        bank.pause(handle, 0.25, false, 1.0).unwrap();
        assert_eq!(bank.record(handle).unwrap().unwrap().pause_debt, 0.125);
        bank.tick(0.125, false, &mut resources);
        assert_eq!(bank.record(handle).unwrap().unwrap().phase, 0.25);
        bank.tick(0.125, false, &mut resources);
        assert_eq!(bank.record(handle).unwrap().unwrap().phase, 0.375);
        assert_eq!(bank.record(handle).unwrap().unwrap().pause_anchor, f32::MAX);
    }

    #[test]
    fn anchored_recovery_keeps_native_add_subtract_rounding_order() {
        let mut entry = RequestRecord::new(request(1, 0), 0);
        entry.pause_remaining = 0.125;
        entry.pause_elapsed = 0.375;
        entry.pause_anchor = 0.25;
        entry.tick_pause(0.0625);
        // total=.5; u=2*.4375/.5-1=.75; phase=.25+.5*.75^2.
        assert_eq!(entry.phase, 0.53125);
        assert_eq!(entry.pause_elapsed, 0.4375);
        assert_eq!(entry.pause_remaining, 0.0625);
    }

    #[test]
    fn native_loop_subtracts_once_but_sampling_wraps_separately() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let mut value = request(1, 0);
        value.flags |= LOOP;
        let handle = bank.start_or_update(value, None, &mut resources).unwrap();
        bank.tick(2.25, false, &mut resources);
        assert_eq!(bank.record(handle).unwrap().unwrap().phase, 1.25);
        assert_eq!(sample_position(1.25, true), 0.25);
        assert_eq!(sample_position(1.25, false), 1.0);
        assert_eq!(wrap_sample_position(-1.0), 1.0);
        assert_eq!(wrap_sample_position(-1.25), 0.75);
    }

    fn params() -> StateAnimParams {
        StateAnimParams {
            alias: 1,
            category: 2,
            priority_resource: 3,
            priority: 50000,
            requested_slot: 99,
            speed_scalar: 1.0,
            start: 0.0,
            end: 0.0,
            duration_seconds: 2.0,
            custom_xyz: [40.0, -40.0, 0.5],
            loop_no_timer: false,
            start_is_normalized: false,
            end_is_normalized: false,
            request_flag_1000: false,
            stop_parameter: false,
            play_mode: 0,
            suppress_automatic_finish: false,
            refresh_outputs: false,
        }
    }

    #[test]
    fn metadata_channel_five_and_play_duration_are_not_blend_weights() {
        let metadata = ResolvedMetadata {
            channel_override: 5,
            duration_adjustment_frames: 0.0,
            flags: 0,
            conflicting_aliases: &[],
            resource_rules: &[],
        };
        let activation = StateAnimActivation {
            elapsed_ms: 500,
            use_first_stop_mode: true,
            remove_lower_exclusive: false,
        };
        let alias = ResolvedAlias {
            kind: AliasKind::Animation,
            query_length_seconds: None,
            record_timing: None,
        };
        let (request, lifetime) =
            prepare_state_anim(params(), activation, Some(alias), Some(metadata)).unwrap();
        assert_eq!(request.channel, 5);
        assert_eq!(request.priority, 32767);
        assert_eq!(request.phase.to_bits(), (0.5 * reciprocal(2.0)).to_bits());
        assert_eq!(request.rate.to_bits(), reciprocal(1.5).to_bits());
        assert_eq!(request.custom_xyz, [32.0, -32.0, 0.5]);
        assert_eq!(lifetime.near_end_delay_ms, 1967);
        assert!(!lifetime.leave_to_finish(1966));
        assert!(lifetime.leave_to_finish(1967));
        let timer = lifetime.timer_plan(500);
        assert_eq!(
            timer,
            TimerPlan {
                remaining_ms: 1500,
                post_timer_one: true,
                post_finish: true,
                play: true
            }
        );
    }

    #[test]
    fn unresolved_alias_and_required_query_are_not_default_channel_zero() {
        let activation = StateAnimActivation {
            elapsed_ms: 0,
            use_first_stop_mode: false,
            remove_lower_exclusive: false,
        };
        assert!(matches!(
            prepare_state_anim(params(), activation, None, None),
            Err(RequestError::MissingAlias(1))
        ));
        let mut params = params();
        params.duration_seconds = 0.0;
        let alias = ResolvedAlias {
            kind: AliasKind::Animation,
            query_length_seconds: None,
            record_timing: None,
        };
        assert!(matches!(
            prepare_state_anim(params, activation, Some(alias), None),
            Err(RequestError::MissingQueryLength(1))
        ));
        let alias = ResolvedAlias {
            kind: AliasKind::AlternateResource,
            query_length_seconds: None,
            record_timing: None,
        };
        assert!(matches!(
            prepare_state_anim(params, activation, Some(alias), None),
            Err(RequestError::UnsupportedResourceKind(1))
        ));
    }

    #[test]
    fn acquisition_release_threshold_clears_only_native_resource_flags() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let rules = [ResourceRule {
            resource: 42,
            release_mode: 2,
            excluded: false,
        }];
        let metadata = ResolvedMetadata {
            channel_override: 0,
            duration_adjustment_frames: 0.0,
            flags: 0,
            conflicting_aliases: &[],
            resource_rules: &rules,
        };
        let handle = bank
            .start_or_update(request(1, 0), Some(metadata), &mut resources)
            .unwrap();
        assert_eq!(resources.retains, 1);
        bank.tick(0.5, false, &mut resources);
        assert_eq!(resources.releases, 1);
        assert_eq!(bank.record(handle).unwrap().unwrap().flags, TIMED);
        bank.end(handle, false, &mut resources).unwrap();
        assert_eq!(resources.releases, 1);
    }

    #[test]
    fn alternate_resource_is_ticked_but_not_selected_and_alternate_bank_errors() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let mut value = request(1, 0);
        value.flags |= ALTERNATE_RESOURCE;
        let handle = bank.start_or_update(value, None, &mut resources).unwrap();
        bank.tick(0.25, false, &mut resources);
        assert_eq!(bank.record(handle).unwrap().unwrap().phase, 0.25);
        assert_eq!(bank.rebuild_inputs().channels[1].alias, 0);
        assert_eq!(
            bank.pause(RequestHandle(6 << 16), 1.0, true, 0.0),
            Err(RequestError::UnsupportedAlternateBank(6))
        );
    }

    fn lifetime() -> PlaybackLifetime {
        PlaybackLifetime {
            duration_seconds: 1.0,
            stop_mode: false,
            near_end_delay_ms: 967,
            loop_no_timer: false,
            suppress_automatic_finish: false,
        }
    }

    #[test]
    fn state_end_retains_one_shot_near_end_but_cancels_early() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let mut playback = None;
        let mut value = request(1, 0);
        value.flags |= REMOVE_AT_END;
        let handle = bank
            .replace_state_anim(&mut playback, value, lifetime(), 0, None, &mut resources)
            .unwrap();
        assert!(
            !bank
                .finish_state_anim(&mut playback, 967, &mut resources)
                .unwrap()
        );
        assert!(playback.is_none());
        assert!(bank.record(handle).unwrap().is_some());
        bank.tick(1.0, false, &mut resources);
        assert!(bank.record(handle).unwrap().is_none());
        let handle = bank
            .replace_state_anim(&mut playback, value, lifetime(), 0, None, &mut resources)
            .unwrap();
        assert!(
            bank.finish_state_anim(&mut playback, 966, &mut resources)
                .unwrap()
        );
        assert!(bank.record(handle).unwrap().is_none());
    }

    #[test]
    fn rejected_replacement_still_ends_previous_state_request() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let mut playback = None;
        let mut value = request(1, 10);
        value.exclusive = true;
        let old = bank
            .replace_state_anim(&mut playback, value, lifetime(), 0, None, &mut resources)
            .unwrap();
        assert_eq!(
            bank.replace_state_anim(
                &mut playback,
                request(2, 9),
                lifetime(),
                0,
                None,
                &mut resources
            ),
            Err(RequestError::ExclusivePriority)
        );
        assert!(playback.is_none());
        assert!(bank.record(old).unwrap().is_none());
    }

    #[test]
    fn reuse_preserves_pause_state_and_explicit_record_restore_is_separate() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        let first = bank
            .start_or_update(request(1, 0), None, &mut resources)
            .unwrap();
        bank.pause(first, 0.5, true, 0.0).unwrap();
        let next = bank
            .start_or_update(request(1, 1), None, &mut resources)
            .unwrap();
        assert_eq!(bank.record(next).unwrap().unwrap().pause_remaining, 0.5);
        assert_eq!(bank.record(next).unwrap().unwrap().pause_anchor, 0.0);
        let mut record = RequestBank::new();
        record.copy_from(&bank);
        bank.pause(next, 0.0, false, 1.0).unwrap();
        bank.tick(0.25, false, &mut resources);
        assert_eq!(bank.rebuild_inputs().channels[1].phase, 0.25);
        assert_eq!(record.rebuild_inputs().channels[1].phase, 0.0);
    }

    #[test]
    fn capacity_rejects_new_entries_but_not_native_reuse() {
        let mut bank = RequestBank::new();
        let mut resources = Resources::default();
        for alias in 1..=CHANNEL_CAPACITY as u64 {
            bank.start_or_update(request(alias, 0), None, &mut resources)
                .unwrap();
        }
        assert_eq!(
            bank.start_or_update(request(257, 0), None, &mut resources),
            Err(RequestError::Capacity)
        );
        assert!(
            bank.start_or_update(request(128, 0), None, &mut resources)
                .is_ok()
        );
        assert_eq!(bank.channels[1].entries.len(), CHANNEL_CAPACITY);
    }

    #[test]
    fn normalized_start_end_and_no_timer_hold_are_distinct() {
        let mut value = params();
        value.start = 0.125;
        value.end = 0.5;
        value.start_is_normalized = true;
        value.end_is_normalized = true;
        value.loop_no_timer = true;
        value.suppress_automatic_finish = true;
        let activation = StateAnimActivation {
            elapsed_ms: 500,
            use_first_stop_mode: true,
            remove_lower_exclusive: false,
        };
        let alias = ResolvedAlias {
            kind: AliasKind::Animation,
            query_length_seconds: None,
            record_timing: None,
        };
        let (request, lifetime) = prepare_state_anim(value, activation, Some(alias), None).unwrap();
        assert_eq!(
            request.phase,
            wrap_sample_position(0.5 * reciprocal(2.0) + 0.125)
        );
        assert_eq!(request.endpoint, 0.5);
        assert_eq!(
            request.flags & (LOOP | REMOVE_AT_END | TIMED),
            LOOP | REMOVE_AT_END | TIMED
        );
        assert!(!request.exclusive);
        assert_eq!(lifetime.near_end_delay_ms, 0);
        assert_eq!(
            lifetime.timer_plan(500),
            TimerPlan {
                remaining_ms: 0,
                post_timer_one: false,
                post_finish: false,
                play: true
            }
        );
    }

    #[test]
    fn command_clock_uses_unsigned_absent_and_backward_rules() {
        assert_eq!(command_frame_seconds(12, 10, 16000), 0.032);
        assert_eq!(command_frame_seconds(2, u32::MAX, 16000), 0.032);
        assert_eq!(command_frame_seconds(9, 10, 16000), 0.0);
        assert_eq!(command_frame_seconds(0, 0, 7000), 0.0);
    }
}
