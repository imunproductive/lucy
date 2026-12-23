//! Native selector scene queries, using the same 104319 primitive kernels
//! as the mover, but with script profiles and exact per-proxy body categories.

use crate::hitscan::SceneRays;
use lucy_script::vm::placement::{PlacementCast, PlacementHit, PlacementOverlap};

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

fn category(map: &SceneRays, id: u32, profile: Option<u64>, ignore: &[u32]) -> u16 {
    let shape = &map
        .placeables
        .contacts
        .as_ref()
        .expect("query has contact world")
        .shapes()[id as usize];
    let bodies = map.profiles.body_mask(profile);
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
        None => shape.filter().mask & map.profiles.map_mask(profile),
    }
}

pub(crate) fn cast(map: &SceneRays, query: &PlacementCast<'_>) -> Option<Option<PlacementHit>> {
    let contacts = map.placeables.contacts.as_ref()?;
    let found = contacts
        .placement_sweep(query.start, query.end, query.radius, |shape| {
            category(map, shape, query.profile, query.ignore)
        })
        .ok()?;
    Some(found.map(|found| PlacementHit {
        point: found.hit.point,
        normal: found.hit.normal,
        entity: part(map, found.shape).map_or(0, |(entity, _)| entity),
        surface: found.surface,
    }))
}

pub(crate) fn overlap(map: &SceneRays, query: &PlacementOverlap<'_>) -> Option<Option<u32>> {
    let contacts = map.placeables.contacts.as_ref()?;
    let found = contacts
        .placement_overlap(query.a, query.b, query.radius, |shape| {
            category(map, shape, query.profile, query.ignore)
        })
        .ok()?;
    Some(found.map(|shape| part(map, shape).map_or(0, |(entity, _)| entity)))
}
