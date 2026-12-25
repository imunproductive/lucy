//! Native selector scene queries, using the same 104319 primitive kernels
//! as the mover, but with script profiles and exact per-proxy body categories.

use crate::hitscan::SceneRays;
use lucy_physics::contact::{
    gjk::{PointSetSize, sweep::ShapeHit},
    math::Vec3,
    placement::{
        geometry_points_sweep, geometry_segment_sweep, placement_geometry_ground,
        points_sweep_bounds, sweep_bounds,
    },
    world::StaticGeometry,
};
use lucy_script::vm::{
    Admission, HullCast,
    placement::{PlacementCast, PlacementHit, PlacementOverlap},
    placement_prompt::{PlacementPromptAttachment, PlacementPromptCast},
};

/// The top bit of a model part's id ([`crate::hitscan::PlaceableRays`]); the
/// contact world's proxies are below it.
const MODEL_PART: u32 = 0x8000_0000;
/// The type `011` of a model's attachment GUID.
const ATTACHMENT: u64 = 0x0080_0000_0000_0000;

/// `query_parts` is sorted by contact-world proxy id, and contains every
/// entity-owned shape, fixed or moving. Absence means static map geometry;
/// so does a prop only the clients make, which the scripts' worlds don't
/// hold.
fn part(map: &SceneRays, shape: u32) -> Option<(u32, u16)> {
    let parts = &map.placeables.query_parts;
    parts
        .binary_search_by_key(&shape, |&(id, _, _)| id)
        .ok()
        .map(|index| (parts[index].1, parts[index].2))
        .filter(|&(entity, _)| !crate::map_breakables::client_made(entity))
}

fn category(map: &SceneRays, id: u32, maps: u16, bodies: u16, ignore: &[u32]) -> u16 {
    let shape = &map
        .placeables
        .contacts
        .as_ref()
        .expect("query has contact world")
        .shapes()[id as usize];
    match part(map, id) {
        Some((entity, category)) => {
            if ignore.contains(&entity) || category & bodies == 0 {
                0
            } else {
                // Body-category admission already happened. A placed model's
                // own triangle map-category word does not replace it.
                u16::MAX
            }
        }
        // The static world's proxies: `0x7FF789D077A0` with the profile's
        // body word (a chunk sensor's 0x800 is outside every profile's).
        None if shape.body_category() & bodies == 0 => 0,
        None => shape.filter().mask & maps,
    }
}

pub(crate) fn cast(map: &SceneRays, query: &PlacementCast<'_>) -> Option<Option<PlacementHit>> {
    let maps = map.profiles.map_mask(query.profile);
    let bodies = map.profiles.body_mask(query.profile);
    sweep(map, query, [0.0; 3], maps, bodies)
}

fn sweep(
    map: &SceneRays,
    query: &PlacementCast<'_>,
    segment: Vec3,
    maps: u16,
    bodies: u16,
) -> Option<Option<PlacementHit>> {
    let contacts = map.placeables.contacts.as_ref()?;
    let found = contacts
        .placement_segment_sweep(query.start, query.end, segment, query.radius, |shape| {
            category(map, shape, maps, bodies, query.ignore)
        })
        .ok()?;
    Some(found.map(|found| PlacementHit {
        point: found.hit.point,
        normal: found.hit.normal,
        entity: part(map, found.shape).map_or(0, |(entity, _)| entity),
        surface: found.surface,
        fraction: found.hit.fraction,
        shape: found.shape,
    }))
}

/// The moving shapes of a payload, all of it a query that carries its tag
/// meets (`vm/wave_front.rs`).
const MOVING: u16 = 0x1000;

/// A scene query (`0x7FF789AFEEB0`) of a hull: the map and its entities,
/// the models' hit shapes when the ray profile meets them, and the entities
/// the match made; the nearest hit.
pub(crate) fn hull_cast(map: &SceneRays, query: &HullCast<'_>) -> Option<Option<PlacementHit>> {
    let &HullCast {
        start,
        end,
        points,
        radius,
        profile,
        admit,
        ..
    } = query;
    let maps = map.profiles.map_mask(profile);
    let bodies = map.profiles.body_mask(profile);
    let contacts = map.placeables.contacts.as_ref()?;
    let mut best = contacts
        .placement_points_sweep(start, end, points, radius, |id| match part(map, id) {
            Some((entity, category)) => {
                let bodies = match admit(entity) {
                    Admission::Passes => 0,
                    Admission::Meets { .. } => bodies,
                    Admission::Moving => MOVING,
                };
                if category & bodies == 0 { 0 } else { u16::MAX }
            }
            None => self::category(map, id, maps, bodies, &[]),
        })
        .ok()?
        .map(|found| PlacementHit {
            point: found.hit.point,
            normal: found.hit.normal,
            entity: part(map, found.shape).map_or(0, |(entity, _)| entity),
            surface: found.surface,
            fraction: found.hit.fraction,
            shape: found.shape,
        });
    let hit_shapes = map.profiles.meets_bodies(profile);
    let mut available = true;
    let mut meet = |found: Result<Option<(ShapeHit, u32)>, PointSetSize>, entity, shape| {
        match found {
            Ok(Some((hit, surface))) => {
                best = Some(PlacementHit {
                    point: hit.point,
                    normal: hit.normal,
                    entity,
                    surface,
                    fraction: hit.fraction,
                    shape,
                });
            }
            Ok(None) => {}
            Err(_) => available = false,
        }
        best.map_or(1.0, |hit| hit.fraction)
    };
    let mut limit = meet(Ok(None), 0, 0);
    if hit_shapes {
        map.placeables.for_each_model_part_in(
            points_sweep_bounds(start, end, points, radius),
            None,
            |id, entity, _, _, category, frame, geometry, flags| {
                if category != 0 || !matches!(admit(entity), Admission::Meets { .. }) {
                    return;
                }
                let found = geometry_points_sweep(
                    geometry,
                    Some(frame),
                    u32::from(flags.unwrap_or(0)) << 16,
                    [start, end],
                    points,
                    radius,
                    u16::MAX,
                    limit,
                );
                limit = meet(found, entity, id);
            },
        );
    }
    let deny = map.profiles.deny_mask(profile);
    for actor in query.actors {
        if actor.filter & deny != 0 {
            continue;
        }
        let Admission::Meets { hostile } = admit(actor.entity) else {
            continue;
        };
        let found = map.actors.sweep(
            actor.definition,
            actor.frame,
            query,
            bodies,
            hit_shapes && actor.filter & 0x1_0000 != 0,
            hostile,
            limit,
        );
        limit = meet(found, actor.entity, MODEL_PART);
    }
    available.then_some(best)
}

/// The top of the moving shapes of the map's `entity`.
pub(crate) fn entity_top(map: &SceneRays, entity: u32) -> Option<f32> {
    let contacts = map.placeables.contacts.as_ref()?;
    map.placeables
        .query_parts
        .iter()
        .filter(|&&(_, owner, category)| owner == entity && category & MOVING != 0)
        .filter_map(|&(shape, _, _)| {
            let shape = contacts.shapes().get(shape as usize)?;
            shape.geometry().bounds(shape.frame())
        })
        .map(|bounds| bounds.high[1])
        .reduce(f32::max)
}

/// A cast of the prompt selector (`STU_4C96470A`), which names its masks
/// itself. With `hit_shapes` it also meets the models' hit shapes, which are
/// no proxies of the contact world.
pub(crate) fn prompt_cast(
    map: &SceneRays,
    query: &PlacementPromptCast<'_>,
) -> Option<Option<PlacementHit>> {
    let PlacementCast {
        start,
        end,
        radius,
        ignore,
        ..
    } = query.cast;
    let segment = query.segment;
    let mut best = sweep(map, &query.cast, segment, query.map_mask, query.body_mask)?;
    if !query.hit_shapes {
        return Some(best);
    }
    let mut available = true;
    map.placeables.for_each_model_part_in(
        sweep_bounds(start, end, segment, radius),
        None,
        |id, entity, _, _, category, frame, geometry, flags| {
            if category != 0 || ignore.contains(&entity) {
                return;
            }
            match geometry_segment_sweep(
                geometry,
                Some(frame),
                u32::from(flags.unwrap_or(0)) << 16,
                [start, end, segment],
                radius,
                u16::MAX,
                best.map_or(1.0, |hit| hit.fraction),
            ) {
                Ok(Some((hit, surface))) => {
                    best = Some(PlacementHit {
                        point: hit.point,
                        normal: hit.normal,
                        entity,
                        surface,
                        fraction: hit.fraction,
                        shape: id,
                    });
                }
                Ok(None) => {}
                Err(_) => available = false,
            }
        },
    );
    available.then_some(best)
}

pub(crate) fn prompt_ground(
    map: &SceneRays,
    hit: &PlacementHit,
    radius: f32,
    allow_no_ground: bool,
    map_mask: u16,
) -> Option<bool> {
    let ground = |geometry: &StaticGeometry, frame| {
        placement_geometry_ground(
            geometry,
            frame,
            hit.point,
            hit.normal,
            hit.surface,
            radius,
            allow_no_ground,
            map_mask,
        )
    };
    if hit.shape & MODEL_PART == 0 {
        let contacts = map.placeables.contacts.as_ref()?;
        let shape = contacts.shapes().get(hit.shape as usize)?;
        return ground(shape.geometry(), shape.frame());
    }
    map.placeables
        .with_model_part(hit.shape, |_, _, _, _, _, frame, geometry, _| {
            ground(geometry, Some(frame))
        })?
}

/// `0x7FF789BC6BA0`: the hit in the entity's component-1 frame, and the
/// attachment its model node names (a name, not a second bone transform).
pub(crate) fn prompt_attachment(
    map: &SceneRays,
    hit: &PlacementHit,
) -> Option<PlacementPromptAttachment> {
    let root = map.placeables.entity_frame(hit.entity, None)?;
    let node = map.placeables.shape_node(hit.shape)?;
    Some(PlacementPromptAttachment {
        point: root
            .inverse_point(hit.point.map(f64::from))?
            .map(|lane| lane as f32),
        entity: hit.entity,
        attachment: if node == 0 {
            0
        } else {
            ATTACHMENT | u64::from(node)
        },
    })
}

pub(crate) fn overlap(map: &SceneRays, query: &PlacementOverlap<'_>) -> Option<Option<u32>> {
    let contacts = map.placeables.contacts.as_ref()?;
    let maps = map.profiles.map_mask(query.profile);
    let bodies = map.profiles.body_mask(query.profile);
    let found = contacts
        .placement_overlap(query.a, query.b, query.radius, |shape| {
            category(map, shape, maps, bodies, query.ignore)
        })
        .ok()?;
    Some(found.map(|shape| part(map, shape).map_or(0, |(entity, _)| entity)))
}
