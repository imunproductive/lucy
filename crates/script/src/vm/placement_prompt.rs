//! The authoritative nonlanding `STU_4C96470A` selector (104319).
//!
//! Base registration 596 begins at B93C30 (no output bindings), ends at a
//! nullsub and assigns its four results in BC6BA0. Client registration 1707
//! owns the per-tick preview: 7F8770 binds slots 0..=2, 7F8B40 updates them,
//! and 7F8950 materializes/unbinds them. Do not duplicate those client links
//! here: three authored selectors alias preview and confirmed position #2478,
//! whose authoritative value must remain entity-local after confirmation.
//!
//! B4802CE3 stays zero while the genuine client previews; 7F8AC0 changes it
//! to one and freezes that preview. The authoritative confirmation edge
//! dispatching BC6BA0 with success/reject plugs is inferred from the authored
//! graph consumers (its dedicated-server caller is not shipped). Geometry is
//! sourced directly: B9EB30 -> BB0E50 -> BAE800, including minimum-distance
//! retries, region tests and attachments, not a hero-specific placement rule.

use super::placement::{PlacementCast, PlacementHit};
use super::*;
use lucy_physics::contact::{
    math::{Vec3, add, cross, dot, scale, sub},
    placement::selector_normalize as normalize,
};
use std::f32::consts::{FRAC_PI_2, PI};

/// C2D280 + CAF3F0 and the component-1 frame in B9EB30. `right` is the
/// transformed local +X axis, used for pitch retries, not a guessed world axis.
#[derive(Clone, Copy, Debug)]
pub struct PlacementPromptFrame {
    pub eye: Vec3,
    pub aim: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub map_mask: u16,
    /// BB0E50's ground-sample body mask: 1081 normally, 1099 for
    /// comp25's 4E9570 mode 4 (which also forces ground map mask 24).
    pub body_mask: u16,
}

/// BAE800's additional swept segment. A zero segment is the shared sphere
/// primitive; a nonzero segment is native query kind 2, swept along the cast.
#[derive(Clone, Copy, Debug)]
pub struct PlacementPromptCast<'a> {
    pub cast: PlacementCast<'a>,
    pub segment: Vec3,
    pub map_mask: u16,
    pub body_mask: u16,
    /// Explicit filter +0x18 bit0: E000 targeting/ground, E001 clearance.
    pub hit_shapes: bool,
    pub deny: u64,
}

/// BC6BA0 transforms a world point into the hit entity's component-1 frame.
/// A model collision subpart additionally resolves through comp4+6F0's u32
/// name table (A9F5760 -> 5F4B20 -> A6C0500) to a type-011 attachment GUID.
/// This is not the scene hit's separate triangle number.
#[derive(Clone, Copy, Debug)]
pub struct PlacementPromptAttachment {
    pub point: Vec3,
    pub entity: u32,
    pub attachment: u64,
}

fn prompt_vector(value: Vec3) -> Value {
    Value::Vector(value.map(f64::from))
}

fn magnitude(value: Vec3) -> f32 {
    let squared = dot(value, value);
    if squared > 1.175_494_4e-36 {
        let estimate = 1.0 / squared.sqrt();
        squared * ((3.0 - squared * (estimate * estimate)) * (estimate * 0.5))
    } else {
        0.0
    }
}

/// 794090: Rodrigues rotation, preserving the native multiply/add ordering.
fn rotate(value: Vec3, axis: Vec3, angle: f32) -> Vec3 {
    let (sine, cosine) = angle.sin_cos();
    let along = (1.0 - cosine) * dot(axis, value);
    let perpendicular = cross(axis, value);
    std::array::from_fn(|k| (along * axis[k] + cosine * value[k]) + perpendicular[k] * sine)
}

/// How far around the hit the faces decide whether it is ground
/// (`0x7FF789BAEB76` to `0x7FF789BB5550`), whatever the search's radius.
const GROUND_RADIUS: f32 = 0.05;

#[derive(Clone, Copy)]
struct Search {
    frame: PlacementPromptFrame,
    length: f32,
    minimum: f32,
    radius: f32,
    step: f32,
    spacing: f32,
    slope: f32,
    height: f32,
    width: f32,
    clearance: f32,
    ceiling: Option<f32>,
    allow_no_ground: bool,
    alternate: bool,
    retry_degrees: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum CandidateFailure {
    Missing,
    AboveCeiling,
    TooNear,
}

impl<W: World + ?Sized> Vm<'_, '_, '_, W> {
    pub(super) fn begin_placement_prompt(&mut self, key: StateKey) {
        self.state_mut(key).expect("placement prompt state").kind =
            StateKind::PlacementPrompt { frozen: 0 };
    }

    pub(super) fn confirm_placement_prompt(
        &mut self,
        key: StateKey,
        node: &Node,
        depth: usize,
    ) -> Result<(), InitFault> {
        let Some(State {
            active: true,
            kind: StateKind::PlacementPrompt { frozen },
            ..
        }) = self.state_mut(key)
        else {
            return Ok(());
        };
        if *frozen != 0 {
            return Ok(());
        }
        // 7F8AC0 invalidates the property only for the 0 -> 1 edge. Even a
        // rejected confirmation freezes preview; only another begin clears it.
        *frozen = 1;
        let Some(found) = self.search_placement_prompt(key.instance, node) else {
            self.report(
                self.site(key.instance, node),
                Issue::UnsupportedField("placement prompt confirmation query"),
            );
            return Ok(());
        };
        if let Some(hit) = found {
            let site = self.site(key.instance, node);
            let Some(placed) = self.world.placement_prompt_attachment(site, &hit) else {
                self.report(site, Issue::UnsupportedField("placement prompt attachment"));
                return Ok(());
            };
            self.put(
                key.instance,
                node,
                "m_1549F0F9",
                Value::Entity(placed.entity),
            )?;
            self.put(
                key.instance,
                node,
                "m_2FECD1E3",
                Value::Asset(placed.attachment),
            )?;
            self.put(
                key.instance,
                node,
                "m_30710B76",
                prompt_vector(placed.point),
            )?;
            self.put(key.instance, node, "m_C3240FFC", Value::Bool(true))?;
            self.follow(key.instance, node, "m_F6955E81", Some(key), depth)?;
        } else {
            // BC6BA0's failure does not overwrite the last position/entity.
            self.put(key.instance, node, "m_C3240FFC", Value::Bool(false))?;
            self.follow(key.instance, node, "m_425337C6", Some(key), depth)?;
        }
        Ok(())
    }

    fn prompt_number(&mut self, id: u16, node: &Node, name: &str, default: f32) -> f32 {
        self.config_number(id, node, field(&node.fields, name))
            .map_or(default, |value| value as f32)
    }

    fn prompt_search(&mut self, id: u16, node: &Node) -> Option<Search> {
        let entity = match self.evaluate_quietly(id, node, field(&node.fields, "m_DC05B2EE"))? {
            Value::Entity(entity) if expr::valid_entity(entity) => entity,
            _ => return None,
        };
        let site = self.site(id, node);
        let frame = self.world.placement_prompt_frame(site, entity)?;
        Some(Search {
            frame,
            minimum: self.prompt_number(id, node, "m_00A23E4B", 0.0),
            length: self.prompt_number(id, node, "m_6386E7B4", 0.0),
            radius: self.prompt_number(id, node, "m_3656A811", 0.0),
            step: self.prompt_number(id, node, "m_B3094B0E", 0.523),
            spacing: self.prompt_number(id, node, "m_B42B2BEB", 0.5).abs(),
            slope: self.prompt_number(id, node, "m_2ADABA5F", 0.34),
            height: self.prompt_number(id, node, "m_15F880A4", 1.0),
            width: self.prompt_number(id, node, "m_33C8E790", 1.75),
            clearance: self.prompt_number(id, node, "m_60B6AF94", 2.0),
            ceiling: if self.flag_or(id, node, "m_B221D18D") {
                Some(self.prompt_number(id, node, "m_6E8CA10B", 0.0))
            } else {
                None
            },
            allow_no_ground: self.flag_or(id, node, "m_E1B36EA9"),
            alternate: self.flag_or(id, node, "m_E7CB0C22"),
            retry_degrees: self.prompt_number(id, node, "m_1B05EA98", 1.0),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn prompt_cast(
        &mut self,
        id: u16,
        node: &Node,
        start: Vec3,
        end: Vec3,
        radius: f32,
        segment: Vec3,
        body_mask: u16,
        hit_shapes: bool,
        search: &Search,
    ) -> Option<Option<PlacementHit>> {
        let profile = rays::profile(field(&node.fields, "m_castFilter")).ok()?;
        let site = self.site(id, node);
        let Value::Entity(entity) =
            self.evaluate_quietly(id, node, field(&node.fields, "m_DC05B2EE"))?
        else {
            return None;
        };
        // C1B680 excludes the searched entity. Keep the common one-entry
        // list on the stack; allocate only if a callback rejects another hit.
        let own = [entity];
        let mut rejected = Vec::new();
        let deny = if search.alternate { 0x85 } else { 0x5 };
        loop {
            let ignore = if rejected.is_empty() {
                own.as_slice()
            } else {
                rejected.as_slice()
            };
            let cast = PlacementCast {
                start,
                end,
                radius,
                profile,
                ignore,
            };
            let hit = self
                .world
                .map_rays()?
                .placement_prompt_cast(&PlacementPromptCast {
                    cast,
                    segment,
                    map_mask: if body_mask == 0x1099 {
                        24
                    } else {
                        search.frame.map_mask
                    },
                    body_mask: if search.alternate {
                        body_mask & !0x80
                    } else {
                        body_mask
                    },
                    hit_shapes,
                    deny,
                })?;
            let Some(hit) = hit else {
                return Some(None);
            };
            if hit.entity == 0
                || (self.world.entity_filter_flags(site, hit.entity)? & deny == 0
                    && self.placement_admits(id, node, "m_castFilter", hit.entity)?)
            {
                return Some(Some(hit));
            }
            if rejected.is_empty() {
                rejected.extend_from_slice(&own);
            }
            rejected.push(hit.entity);
        }
    }

    fn prompt_condition(&mut self, id: u16, node: &Node, point: Vec3) -> Option<bool> {
        let condition = field(&node.fields, "m_73D52CDF");
        if condition.is_null() {
            return Some(true);
        }
        // BB0E50 binds candidate position to instance ForCode variable 0078,
        // not to a message parameter, without notifying ordinary watchers.
        self.evaluate_with_variable(
            id,
            node,
            condition,
            expr::Variable {
                scope: expr::Scope::Instance,
                id: 0x78,
            },
            prompt_vector(point),
        )
        .map(|value| truthy(&value))
    }

    fn search_placement_prompt(&mut self, id: u16, node: &Node) -> Option<Option<PlacementHit>> {
        let mut search = self.prompt_search(id, node)?;
        if search.spacing <= 0.000_000_119_209_29 {
            return Some(None);
        }
        let eye = search.frame.eye;
        // The client's own arcsine (0.13 degrees off at 18): the first
        // retry turns to a whole multiple of the step in that measure.
        let angle = FRAC_PI_2 - expr::client_asin(dot(search.frame.up, search.frame.aim));
        let mut increment = search.retry_degrees * 0.017_453_292;
        if increment <= 0.0 {
            increment = angle;
        }
        let mut retries = ((angle / increment).abs() as i32).min(10);
        let mut adjustment = increment - (angle - (angle / increment).trunc() * increment);
        let mut reach = search.length;
        let initial_end = add(eye, scale(search.frame.aim, reach));
        if let Some(point) =
            self.world
                .placement_prompt_region(self.site(id, node), eye, initial_end)?
        {
            reach = magnitude(sub(point, eye));
        }
        loop {
            let end = add(eye, scale(search.frame.aim, reach));
            let hit = self.prompt_cast(
                id,
                node,
                eye,
                end,
                search.radius + 0.015,
                [0.0; 3],
                0x1081,
                false,
                &search,
            )?;
            let (mut first, mut second, radius) = if let Some(hit) = hit {
                let offset = if hit.normal[1] > 0.719_34 {
                    [0.0, 1.0, 0.0]
                } else {
                    hit.normal
                };
                let a = add(hit.point, scale(offset, search.step));
                let b = sub(hit.point, scale(search.frame.aim, search.step));
                let center = add(eye, scale(sub(end, eye), hit.fraction));
                let delta = sub(center, eye);
                let start = if dot(delta, delta) >= 0.000_225 {
                    sub(center, scale(delta, 0.015 / magnitude(delta)))
                } else {
                    eye
                };
                let a_blocked = self
                    .prompt_cast(
                        id,
                        node,
                        start,
                        a,
                        search.radius,
                        [0.0; 3],
                        0x1081,
                        false,
                        &search,
                    )?
                    .is_some();
                let b_blocked = self
                    .prompt_cast(
                        id,
                        node,
                        start,
                        b,
                        search.radius,
                        [0.0; 3],
                        0x1081,
                        false,
                        &search,
                    )?
                    .is_some();
                match (a_blocked, b_blocked) {
                    (true, true) => return Some(None),
                    (true, false) => (b, b, search.radius),
                    (false, true) => (a, a, search.radius),
                    (false, false) => (a, b, search.radius),
                }
            } else {
                (end, end, search.radius + 0.015)
            };
            let minimum_squared = search.minimum * search.minimum;
            if dot(sub(first, eye), sub(first, eye)) < minimum_squared {
                first = second;
            } else if dot(sub(second, eye), sub(second, eye)) < minimum_squared {
                second = first;
            }
            let (found, retry) = if dot(sub(first, eye), sub(first, eye)) < minimum_squared {
                (None, true)
            } else {
                self.prompt_candidates(id, node, &search, [first, second], reach, radius)?
            };
            if found.is_some() || !retry || retries <= 0 {
                return Some(found);
            }
            retries -= 1;
            // B9EB30 performs -increment then +the first residual adjustment;
            // later retries have no residual. The axis is model-local +X.
            search.frame.aim = rotate(search.frame.aim, search.frame.right, -increment);
            search.frame.aim = rotate(search.frame.aim, search.frame.right, adjustment);
            adjustment = 0.0;
        }
    }

    fn prompt_candidates(
        &mut self,
        id: u16,
        node: &Node,
        search: &Search,
        [first, second]: [Vec3; 2],
        reach: f32,
        radius: f32,
    ) -> Option<(Option<PlacementHit>, bool)> {
        let eye = search.frame.eye;
        let first_distance = magnitude(sub(eye, first));
        let second_distance = magnitude(sub(eye, second));
        if dot(sub(eye, first), sub(eye, first)) < 1.175_494_4e-36
            || dot(sub(eye, second), sub(eye, second)) < 1.175_494_4e-36
        {
            return Some((None, false));
        }
        let first_direction = normalize(sub(eye, first));
        let second_direction = normalize(sub(eye, second));
        let count = (second_distance / search.spacing + 0.5) as i32;
        let interval = if count > 0 {
            second_distance / count as f32
        } else {
            search.spacing
        };
        let first_count = ((first_distance / search.step + 0.5) as i32).min(2);
        let mut best = None;
        let mut best_offset = f32::MAX;
        // BB0E50: camera 1 m behind eye, first candidate on the centerline,
        // world +Y row (not a newly orthogonalized view basis).
        let forward = scale(first_direction, -1.0);
        let flat = forward[0] * forward[0] + forward[2] * forward[2];
        let mut projected = f32::MAX;
        for (candidate, distance, direction, spacing, count, segment) in [
            (
                first,
                first_distance,
                first_direction,
                search.step,
                first_count,
                false,
            ),
            (
                second,
                second_distance,
                second_direction,
                interval,
                count,
                true,
            ),
        ] {
            let mut index = 0;
            let mut limit = count;
            while index < limit {
                let hit = self.prompt_candidate(
                    id, node, search, candidate, distance, direction, spacing, index, reach,
                    radius, segment,
                )?;
                if let Ok(hit) = hit {
                    if self.prompt_condition(id, node, hit.point)? {
                        let relative = sub(hit.point, eye);
                        let (depth, vertical) = if flat > 0.0 {
                            let depth =
                                (relative[0] * forward[0] + relative[2] * forward[2]) / flat;
                            (depth, relative[1] - depth * forward[1])
                        } else {
                            (relative[1] / forward[1], 0.0)
                        };
                        if depth + 1.0 >= 0.000_001_192_092_9 {
                            projected = (vertical / (depth + 1.0)).abs();
                        }
                        if projected < best_offset {
                            best_offset = projected;
                            best = Some(hit);
                        }
                        // C0F0180A defaults on: one first-path candidate;
                        // two more second-path samples after the first result.
                        if !segment {
                            break;
                        }
                        limit = limit.min(index + 3);
                    }
                }
                index += 1;
            }
        }
        // BB0E50 itself returns Missing if no accepted candidate; only the
        // outer minimum-distance test requests a pitch retry in this caller.
        Some((best, false))
    }

    #[allow(clippy::too_many_arguments)]
    fn prompt_candidate(
        &mut self,
        id: u16,
        node: &Node,
        search: &Search,
        candidate: Vec3,
        distance: f32,
        direction: Vec3,
        spacing: f32,
        index: i32,
        reach: f32,
        radius: f32,
        swept_segment: bool,
    ) -> Option<Result<PlacementHit, CandidateFailure>> {
        let start = add(candidate, scale(direction, index as f32 * spacing));
        let next = add(
            candidate,
            scale(
                direction,
                (index + if direction[1] < 0.0 { -1 } else { 1 }) as f32 * spacing,
            ),
        );
        let angle = (PI - search.slope) - ((1.0 - search.frame.aim[1]) * FRAC_PI_2);
        // BAC760's current sample distance is passed as the second sin-law
        // factor (BAE800 uses remaining distance along the candidate path).
        let drop = if angle > 0.0 {
            ((distance - index as f32 * spacing) * search.slope.sin() / angle.sin()).min(reach)
        } else {
            reach
        } + search.step;
        let end = add(start, [0.0, -drop, 0.0]);
        // Without a segment BAE800 clears the query's radius (`0x7FF789BAEA4B`,
        // +0x1A0): the sample is a ray.
        let (segment, sample_radius) = if swept_segment && !(direction[1] < 0.0 && index == 0) {
            (sub(next, start), radius)
        } else {
            ([0.0; 3], 0.0)
        };
        let Some(hit) = self.prompt_cast(
            id,
            node,
            start,
            end,
            sample_radius,
            segment,
            search.frame.body_mask,
            false,
            search,
        )?
        else {
            return Some(Err(CandidateFailure::Missing));
        };
        let ground_mask = if search.frame.body_mask == 0x1099 {
            24
        } else {
            search.frame.map_mask
        };
        if self
            .world
            .placement_prompt_region(self.site(id, node), hit.point, hit.point)?
            .is_some()
            || !self.world.placement_prompt_ground(
                self.site(id, node),
                &hit,
                GROUND_RADIUS,
                search.allow_no_ground,
                ground_mask,
            )?
        {
            return Some(Err(CandidateFailure::Missing));
        }
        if search.ceiling.is_some_and(|ceiling| hit.point[1] > ceiling) {
            return Some(Err(CandidateFailure::AboveCeiling));
        }
        if dot(
            sub(search.frame.eye, hit.point),
            sub(search.frame.eye, hit.point),
        ) < search.minimum * search.minimum
        {
            return Some(Err(CandidateFailure::TooNear));
        }
        let mut point = hit.point;
        let center_y = start[1] + (end[1] - start[1]) * hit.fraction;
        point[1] += (start[1] - center_y).min(0.015);
        let half = search.clearance * 0.5;
        let sight_height = if half > 0.004 {
            half + 0.1
        } else {
            search.height
        };
        let raised = add(point, [0.0, sight_height, 0.0]);
        if self
            .prompt_cast(
                id,
                node,
                raised,
                search.frame.eye,
                0.0,
                [0.0; 3],
                0x1081,
                true,
                search,
            )?
            .is_some()
            || self
                .prompt_cast(
                    id,
                    node,
                    search.frame.eye,
                    raised,
                    0.0,
                    [0.0; 3],
                    0x1081,
                    true,
                    search,
                )?
                .is_some()
            || (half > 0.004
                && !field(&node.fields, "m_15F880A4").is_null()
                && self
                    .prompt_cast(
                        id,
                        node,
                        raised,
                        add(point, [0.0, search.height, 0.0]),
                        0.0,
                        [0.0; 3],
                        0x1081,
                        true,
                        search,
                    )?
                    .is_some())
        {
            return Some(Err(CandidateFailure::Missing));
        }
        // BAE210 is an upward sphere sweep, not a capsule overlap. Even
        // clearance0 retains the native width/2 radius and its downward end.
        let start = add(point, [0.0, search.width * 0.5 + 0.1, 0.0]);
        let end = add(start, [0.0, search.clearance - search.width * 0.5, 0.0]);
        if self
            .prompt_cast(
                id,
                node,
                start,
                end,
                search.width * 0.5,
                [0.0; 3],
                0x1081,
                true,
                search,
            )?
            .is_some()
        {
            return Some(Err(CandidateFailure::Missing));
        }
        Some(Ok(hit))
    }
}
