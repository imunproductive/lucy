//! The collision caches `collision/<map>.col` (format 8): a map's static
//! collision as the character mover sees it (`tools/build_collision.py`,
//! `ow174/game/collision.py`), and `collision/<map>.rays.col`, the same
//! with every category, as the shots see it (`--ray-geometry`). The
//! server's reader is `lucy_physics::collision::cache`.
//!
//! Where it comes from (the client's map chunk 0x11): each map has one chunk
//! of kind 0x11 (see [`crate::map_chunk`]). It holds the game's own physics
//! shapes, which `0x7FF78AA51DA0` makes in this order:
//! - `u32 count[4], u64 offset[4]`: slot 0 spheres, 1 capsules, 2 convex
//!   polytopes, 3 triangle meshes;
//! - sphere (36 B): `f32 centre[3], radius; 12 B; u16 mask, material,
//!   surface flags; u8 sensor, u8 0`;
//! - capsule (56 B): `8 B; f32 a[3], b[3], radius; 12 B; u16 mask,
//!   material, surface flags; u8 sensor, u8 0`;
//! - mesh (56 B each): `u64 nodes, verts, tris; u32 node count, vert count,
//!   tri count, depth; f32 area; u32 0; u16 root mask; u8 sensor; u8 0;
//!   u32 0`; vertex `f32 x, y, z, 0`; triangle (32 B) `u32 v[3], i32
//!   neighbour[3], u16 material, u16 surface, u16 mask, u16 0`; BVH node
//!   (32 B) `f32 low[3], high[3]; i32 first triangle (leaf) or offset to the
//!   second child (the first is the next node); u16 mask; u8 split axis;
//!   u8 leaf triangle count`;
//! - polytope (88 B): `u64 verts, planes, half edges, faces; f32
//!   centroid[3]; u32 vert, face, edge count; f32 volume, area, 3 x f32; u16
//!   mask, u16 material, u16 surface_flags, u8 sensor, u8 0, u32 0`;
//!   vertices `f32[3]`; faces `u8 first edge`; half edges `{s8 twin,
//!   u8 origin, u8 face, u8 next}`.
//!
//! A shape's body category is 1, or 0x800 when its sensor byte is set
//! (`0x7FF78AA51DA0`); the mover (`0x1481`) and most queries do not admit
//! sensors. A triangle's mask is the query categories it stops. The mover
//! queries with its team's proxy bit (0x08 team 0, 0x10 team 1), so only
//! triangles with one of them matter: about a sixth of a map's triangles
//! (the movement hull). A triangle whose surface has bit 0 is not ground
//! (the client's probe skips it).
//!
//! The chunk does not hold the props the client makes from the map's entity
//! placeables (fences, crates, clip boxes): their models' physics shapes are
//! added from [`crate::props`], each with the placeable's identifier when it
//! has one, since such a prop exists only in the game modes that list it.
//!
//! The cache keeps the shapes the way the client's physics engine has them:
//! each mesh's triangles in chunk order with their wing vertices, the
//! polytopes whole, the props as their models' shapes placed with the
//! placeable's translation, rotation and scale, every shape with its native
//! body category, admission mask and low (material) and high (surface)
//! property words.
//!
//! The ray cache (Python's `--ray-geometry` side cache) keeps every shape of
//! every category, the props' static shapes too, and says so in its header
//! (`geometry`, `category_mask`, `prop_scope`). The shots and projectiles
//! query it with their ray profile's map mask: about six times the
//! movement cache's triangles, the visual detail the mover's hull leaves
//! out (refs report `WeaponRays.md`). It keeps each mesh whole, with its
//! native BVH, whose leaves name triangles by their record order, and the
//! props' holder masks as the client packs them; the server's canonical
//! contact world is built from it.

use std::io::Write;

use flate2::{Compression, write::ZlibEncoder};

use crate::{
    Install, Output, Result, asset_error, guid_name,
    map_chunk::{COLLISION, chunk_guid, read_chunk},
    props::{self, Hull, MOVER, Placed, Record, Shape},
};

const MAGIC: &[u8; 8] = b"OW174COL";
/// 8 retains every native descriptor word of a shape (body category, low
/// material, high surface flags), the chunk's spheres and capsules and the
/// meshes' BVHs. Earlier formats omitted them.
const VERSION: u32 = 8;
/// The Practice Range, the map the runtime pack ships a cache for.
const PRACTICE_RANGE: u64 = 0x0800_0000_0000_0688;
const PRACTICE_RANGE_NAME: &str = "Practice Range";
/// The ray cache's header marks (collision.py `RAY_GEOMETRY`,
/// `ALL_CATEGORIES`, `RAY_PROP_SCOPE`), which the server's reader checks.
const RAY_GEOMETRY: &str = "expanded-static-rays";
const ALL_CATEGORIES: u16 = 0xFFFF;
const RAY_PROP_SCOPE: &str = "indexed-static-models";

/// Which shapes a cache keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Geometry {
    /// Those that stop the mover ([`MOVER`]).
    Movement,
    /// Every one ([`ALL_CATEGORIES`]).
    Rays,
}

impl Geometry {
    fn category(self) -> u16 {
        match self {
            Self::Movement => MOVER,
            Self::Rays => ALL_CATEGORIES,
        }
    }
}

/// The derivation: the Practice Range's cache, the only one the runtime
/// pack has; the server builds the others on demand with [`collision_cache`].
pub(crate) fn derive(install: &Install, _out: &std::path::Path) -> Result<Vec<Output>> {
    Ok(vec![collision_cache(
        install,
        PRACTICE_RANGE,
        PRACTICE_RANGE_NAME,
    )?])
}

/// The derivation of the Practice Range's ray cache; the server builds the
/// others on demand with [`ray_cache`].
pub(crate) fn derive_rays(install: &Install, _out: &std::path::Path) -> Result<Vec<Output>> {
    Ok(vec![ray_cache(
        install,
        PRACTICE_RANGE,
        PRACTICE_RANGE_NAME,
    )?])
}

/// One map's movement collision cache, `collision/<index>.col`, named in its
/// header (the server's map name).
pub fn collision_cache(install: &Install, map: u64, name: &str) -> Result<Output> {
    cache(install, map, name, Geometry::Movement)
}

/// One map's ray cache, `collision/<index>.rays.col`: every shape of the
/// chunk and the props' static shapes, whatever their masks (collision.py
/// `build(..., ray_geometry=True)`).
pub fn ray_cache(install: &Install, map: u64, name: &str) -> Result<Output> {
    cache(install, map, name, Geometry::Rays)
}

fn cache(install: &Install, map: u64, name: &str, geometry: Geometry) -> Result<Output> {
    let chunk = chunk_guid(map, COLLISION);
    let data = read_chunk(install, map, COLLISION)?
        .ok_or_else(|| asset_error(format!("no collision chunk for map {map:#x}")))?;
    let ckey = install
        .game()
        .asset(chunk)
        .map(|asset| {
            asset
                .ckey
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        })
        .expect("a chunk that reads has a manifest record");
    let category = geometry.category();
    let parsed = parse_chunk(&data, category)
        .map_err(|reason| asset_error(format!("{}: {reason}", guid_name(chunk))))?;
    let (models, placed) = props::map_shapes(install, map, category, geometry == Geometry::Rays)
        .map_err(|error| asset_error(format!("the props of map {map:#x}: {error}")))?;
    let mut identifiers: Vec<u64> = placed
        .iter()
        .map(|placed| placed.1)
        .filter(|id| *id != 0)
        .collect();
    identifiers.sort_unstable();
    identifiers.dedup();
    let source = Source {
        map,
        chunk,
        ckey,
        props: placed.len(),
        geometry,
    };
    let suffix = match geometry {
        Geometry::Movement => "col",
        Geometry::Rays => "rays.col",
    };
    Ok(Output {
        path: format!("collision/{:04X}.{suffix}", map & 0xFFFF_FFFF),
        bytes: pack(name, &parsed, &source, &models, &placed, &identifiers)?,
    })
}

/// A mesh of the chunk: its native body category, its kept vertices and
/// triangles (vertex numbers into the kept vertices) and, when it keeps
/// every triangle, its native BVH nodes (32 bytes each, verbatim).
struct Mesh {
    body: u16,
    vertices: Vec<[f32; 3]>,
    records: Vec<Record>,
    nodes: Vec<u8>,
}

/// The shapes of a collision chunk that stop the category, each with its
/// native body category (1, or 0x800 for a sensor, `0x7FF78AA51DA0`).
struct Chunk {
    meshes: Vec<Mesh>,
    hulls: Vec<(u16, Hull)>,
    /// Spheres, then capsules.
    rounds: Vec<(u16, Shape)>,
}

fn body(sensor: u8) -> u16 {
    if sensor != 0 { 0x800 } else { 1 }
}

/// The shapes of a collision chunk that stop the category. A mesh keeps
/// only its triangles that stop it, in chunk order, its vertices renumbered
/// in the order those triangles name them (corners and wings; a wing out of
/// the mesh is -1); for every category ([`ALL_CATEGORIES`]) it keeps all of
/// them, so its BVH leaves still name them, and the BVH.
fn parse_chunk(data: &[u8], category: u16) -> Result<Chunk, String> {
    let u16_at = |at: usize| -> Result<u16, String> { Ok(u16::from_le_bytes(take(data, at)?)) };
    let u32_at = |at: usize| -> Result<u32, String> { Ok(u32::from_le_bytes(take(data, at)?)) };
    let u64_at = |at: usize| -> Result<usize, String> {
        usize::try_from(u64::from_le_bytes(take(data, at)?))
            .map_err(|_| "offset out of range".into())
    };
    let f32_at = |at: usize| -> Result<f32, String> { Ok(f32::from_le_bytes(take(data, at)?)) };
    let byte = |at: usize| -> Result<u8, String> { Ok(take::<1>(data, at)?[0]) };
    let point = |at: usize| -> Result<[f32; 3], String> {
        Ok([f32_at(at)?, f32_at(at + 4)?, f32_at(at + 8)?])
    };
    let every = category == ALL_CATEGORIES;
    let mut rounds = Vec::new();
    let (sphere_count, sphere_table) = (u32_at(0)? as usize, u64_at(16)?);
    for number in 0..sphere_count {
        let base = sphere_table + 36 * number;
        let mask = u16_at(base + 28)?;
        if mask & category != 0 {
            rounds.push((
                body(byte(base + 34)?),
                Shape::Sphere(
                    mask,
                    u16_at(base + 30)?,
                    u16_at(base + 32)?,
                    point(base)?,
                    f32_at(base + 12)?,
                ),
            ));
        }
    }
    let (capsule_count, capsule_table) = (u32_at(4)? as usize, u64_at(24)?);
    for number in 0..capsule_count {
        let base = capsule_table + 56 * number;
        let mask = u16_at(base + 48)?;
        if mask & category != 0 {
            rounds.push((
                body(byte(base + 54)?),
                Shape::Capsule(
                    mask,
                    u16_at(base + 50)?,
                    u16_at(base + 52)?,
                    point(base + 8)?,
                    point(base + 20)?,
                    f32_at(base + 32)?,
                ),
            ));
        }
    }
    let (hull_count, mesh_count) = (u32_at(8)? as usize, u32_at(12)? as usize);
    let (hull_table, mesh_table) = (u64_at(32)?, u64_at(40)?);
    let mut hulls = Vec::new();
    for number in 0..hull_count {
        let base = hull_table + 88 * number;
        let [verts, planes, edges, faces] = [0, 8, 16, 24].map(|at| u64_at(base + at));
        let (verts, planes, edges, faces) = (verts?, planes?, edges?, faces?);
        let centroid = point(base + 32)?;
        let vert_count = u32_at(base + 44)? as usize;
        let face_count = u32_at(base + 48)? as usize;
        let edge_count = u32_at(base + 52)? as usize;
        let mask = u16_at(base + 76)?;
        if mask & category == 0 {
            continue;
        }
        let points = (0..vert_count)
            .map(|n| point(verts + 12 * n))
            .collect::<Result<Vec<_>, _>>()?;
        let half = (0..edge_count)
            .map(|n| take::<4>(data, edges + 4 * n))
            .collect::<Result<Vec<_>, _>>()?;
        let face_list = data
            .get(faces..faces + face_count)
            .ok_or("polytope faces run past the chunk")?
            .to_vec();
        for (face, first) in face_list.iter().enumerate() {
            let mut edge = *first;
            for _ in 0..edge_count {
                let [_twin, _origin, owner, following] = *half
                    .get(edge as usize)
                    .ok_or("half edge out of the polytope")?;
                if owner as usize != face {
                    return Err("polytope face loop leaves its face".into());
                }
                edge = following;
                if edge == *first {
                    break;
                }
            }
        }
        let plane_list = (0..face_count)
            .map(|n| {
                let at = planes + 16 * n;
                Ok([
                    f32_at(at)?,
                    f32_at(at + 4)?,
                    f32_at(at + 8)?,
                    f32_at(at + 12)?,
                ])
            })
            .collect::<Result<Vec<_>, String>>()?;
        hulls.push((
            body(byte(base + 82)?),
            Hull {
                mask,
                material: u16_at(base + 78)?,
                surface_flags: u16_at(base + 80)?,
                centroid,
                points,
                planes: plane_list,
                faces: face_list,
                half,
            },
        ));
    }
    let mut meshes = Vec::new();
    for number in 0..mesh_count {
        let base = mesh_table + 56 * number;
        let (nodes, verts, tris) = (u64_at(base)?, u64_at(base + 8)?, u64_at(base + 16)?);
        let node_count = u32_at(base + 24)? as usize;
        let vert_count = u32_at(base + 28)? as usize;
        let tri_count = u32_at(base + 32)? as usize;
        if nodes + 32 * node_count > data.len() {
            return Err("mesh BVH runs past the chunk".into());
        }
        if verts + 16 * vert_count > data.len() || tris + 32 * tri_count > data.len() {
            return Err("mesh runs past the chunk".into());
        }
        let mut numbers: Vec<Option<i32>> = vec![None; vert_count];
        let mut order: Vec<usize> = Vec::new();
        let mut kept = Vec::new();
        for record in data[tris..tris + 32 * tri_count].chunks_exact(32) {
            let word = |k: usize| i32::from_le_bytes(record[4 * k..4 * k + 4].try_into().unwrap());
            let half = |k: usize| u16::from_le_bytes([record[2 * k], record[2 * k + 1]]);
            let (material, surface, mask) = (half(12), half(13), half(14));
            if !every && mask & category == 0 {
                continue;
            }
            // The corners are unsigned, the wings signed; both index the mesh.
            let vertices = [
                u32::from_le_bytes(record[0..4].try_into().unwrap()) as i64,
                u32::from_le_bytes(record[4..8].try_into().unwrap()) as i64,
                u32::from_le_bytes(record[8..12].try_into().unwrap()) as i64,
                i64::from(word(3)),
                i64::from(word(4)),
                i64::from(word(5)),
            ];
            let renamed = vertices.map(|vertex| {
                let Ok(vertex) = usize::try_from(vertex) else {
                    return -1;
                };
                if vertex >= vert_count {
                    return -1;
                }
                *numbers[vertex].get_or_insert_with(|| {
                    order.push(vertex);
                    order.len() as i32 - 1
                })
            });
            if renamed[..3].iter().any(|vertex| *vertex < 0) {
                return Err("triangle corner out of the mesh".into());
            }
            kept.push((renamed, mask, surface, material));
        }
        let vertices = order
            .iter()
            .map(|vertex| point(verts + 16 * vertex))
            .collect::<Result<Vec<_>, _>>()?;
        meshes.push(Mesh {
            body: body(byte(base + 50)?),
            vertices,
            records: kept,
            nodes: if every {
                data[nodes..nodes + 32 * node_count].to_vec()
            } else {
                Vec::new()
            },
        });
    }
    Ok(Chunk {
        meshes,
        hulls,
        rounds,
    })
}

/// The triangles of a collision chunk's meshes whose mask is exactly `mask`,
/// as their corners, in chunk order.
pub(crate) fn mask_triangles(data: &[u8], mask: u16) -> Result<Vec<[[f32; 3]; 3]>, String> {
    let u16_at = |at: usize| -> Result<u16, String> { Ok(u16::from_le_bytes(take(data, at)?)) };
    let u32_at = |at: usize| -> Result<u32, String> { Ok(u32::from_le_bytes(take(data, at)?)) };
    let u64_at = |at: usize| -> Result<usize, String> {
        usize::try_from(u64::from_le_bytes(take(data, at)?))
            .map_err(|_| "offset out of range".into())
    };
    let f32_at = |at: usize| -> Result<f32, String> { Ok(f32::from_le_bytes(take(data, at)?)) };
    let (mesh_count, mesh_table) = (u32_at(12)? as usize, u64_at(40)?);
    let mut out = Vec::new();
    for number in 0..mesh_count {
        let base = mesh_table + 56 * number;
        let verts = u64_at(base + 8)?;
        let tris = u64_at(base + 16)?;
        let vert_count = u32_at(base + 28)? as usize;
        let tri_count = u32_at(base + 32)? as usize;
        for record in (0..tri_count).map(|k| tris + 32 * k) {
            if u16_at(record + 28)? != mask {
                continue;
            }
            let corner = |k: usize| -> Result<[f32; 3], String> {
                let vertex = u32_at(record + 4 * k)? as usize;
                if vertex >= vert_count {
                    return Err("triangle corner out of the mesh".into());
                }
                let at = verts + 16 * vertex;
                Ok([f32_at(at)?, f32_at(at + 4)?, f32_at(at + 8)?])
            };
            out.push([corner(0)?, corner(1)?, corner(2)?]);
        }
    }
    Ok(out)
}

fn take<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N], String> {
    data.get(at..at + N)
        .map(|bytes| bytes.try_into().unwrap())
        .ok_or_else(|| "collision chunk is truncated".into())
}

/// Where a cache came from, in its header.
struct Source {
    map: u64,
    chunk: u64,
    ckey: String,
    props: usize,
    geometry: Geometry,
}

/// The cache file: magic, version, a JSON header and the zlib-packed shapes:
/// the chunk's meshes ([`put_mesh`]), its polytopes ([`put_hull`]), its
/// spheres and capsules ([`put_shape`]), the props' models (their shapes,
/// each a kind byte and its record) and the placements (u32 model, u16
/// group: 0, or k when only the game modes that list the header's k-th
/// identifier have it; translation, scale, rotation).
fn pack(
    name: &str,
    chunk: &Chunk,
    source: &Source,
    models: &[Vec<(u16, Shape)>],
    placed: &[Placed],
    identifiers: &[u64],
) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for mesh in &chunk.meshes {
        put_mesh(
            &mut out,
            mesh.body,
            &mesh.vertices,
            &mesh.records,
            &mesh.nodes,
        );
    }
    for (body, hull) in &chunk.hulls {
        put_hull(&mut out, *body, hull);
    }
    for (body, shape) in &chunk.rounds {
        put_shape(&mut out, *body, shape);
    }
    for shapes in models {
        out.extend((shapes.len() as u16).to_le_bytes());
        for (body, shape) in shapes {
            put_shape(&mut out, *body, shape);
        }
    }
    for (model, identifier, translation, scale, rotation) in placed {
        let group = match identifiers.iter().position(|id| id == identifier) {
            Some(index) if *identifier != 0 => index as u16 + 1,
            _ => 0,
        };
        out.extend((*model as u32).to_le_bytes());
        out.extend(group.to_le_bytes());
        floats(&mut out, translation.iter().chain(scale).chain(rotation));
    }
    let header = header(name, chunk, source, models.len(), placed.len(), identifiers);
    // The fastest level packs these shapes as small as the default does.
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&out)?;
    let payload = encoder.finish()?;
    let mut blob = Vec::with_capacity(16 + header.len() + payload.len());
    blob.extend(MAGIC);
    blob.extend(VERSION.to_le_bytes());
    blob.extend((header.len() as u32).to_le_bytes());
    blob.extend(header.as_bytes());
    blob.extend(payload);
    Ok(blob)
}

fn floats<'a>(out: &mut Vec<u8>, values: impl Iterator<Item = &'a f32>) {
    for value in values {
        out.extend(value.to_le_bytes());
    }
}

/// A mesh: vertices (f32 x, y, z), triangles (i32 corners and wings), u16
/// masks, u16 surfaces, u16 materials, BVH nodes (32 bytes each), u16 body.
fn put_mesh(out: &mut Vec<u8>, body: u16, vertices: &[[f32; 3]], records: &[Record], nodes: &[u8]) {
    floats(out, vertices.iter().flatten());
    for (corners, ..) in records {
        for corner in corners {
            out.extend(corner.to_le_bytes());
        }
    }
    for (_, mask, ..) in records {
        out.extend(mask.to_le_bytes());
    }
    for (_, _, surface, _) in records {
        out.extend(surface.to_le_bytes());
    }
    for (.., material) in records {
        out.extend(material.to_le_bytes());
    }
    out.extend(nodes);
    out.extend(body.to_le_bytes());
}

/// A polytope: u16 body, mask, vertex, face and edge counts, material and
/// surface flags, then its centroid, vertices, planes, faces, half edges.
fn put_hull(out: &mut Vec<u8>, body: u16, hull: &Hull) {
    for count in [
        body as usize,
        hull.mask as usize,
        hull.points.len(),
        hull.planes.len(),
        hull.half.len(),
        hull.material as usize,
        hull.surface_flags as usize,
    ] {
        out.extend((count as u16).to_le_bytes());
    }
    floats(out, hull.centroid.iter());
    floats(out, hull.points.iter().flatten());
    floats(out, hull.planes.iter().flatten());
    out.extend(&hull.faces);
    out.extend(hull.half.iter().flatten());
}

/// A shape: its kind (0 sphere, 1 capsule, 2 polytope, 3 mesh), then a
/// round's u16 body, mask, material, surface flags and geometry; a
/// polytope's record; a mesh's u16 holder mask, u32 vertex, triangle and
/// node counts and record.
fn put_shape(out: &mut Vec<u8>, body: u16, shape: &Shape) {
    match shape {
        Shape::Sphere(mask, material, flags, centre, radius) => {
            out.push(0);
            for word in [body, *mask, *material, *flags] {
                out.extend(word.to_le_bytes());
            }
            floats(out, centre.iter().chain([radius]));
        }
        Shape::Capsule(mask, material, flags, a, b, radius) => {
            out.push(1);
            for word in [body, *mask, *material, *flags] {
                out.extend(word.to_le_bytes());
            }
            floats(out, a.iter().chain(b).chain([radius]));
        }
        Shape::Hull(hull) => {
            out.push(2);
            put_hull(out, body, hull);
        }
        Shape::Mesh(mask, vertices, records, nodes) => {
            out.push(3);
            out.extend(mask.to_le_bytes());
            for count in [vertices.len(), records.len(), nodes.len() / 32] {
                out.extend((count as u32).to_le_bytes());
            }
            put_mesh(out, body, vertices, records, nodes);
        }
    }
}

/// The JSON header as Python's `json.dumps(header, sort_keys=True)` writes
/// it: keys sorted, `", "` and `": "` between items, non-ASCII escaped.
fn header(
    name: &str,
    chunk: &Chunk,
    source: &Source,
    models: usize,
    placements: usize,
    identifiers: &[u64],
) -> String {
    let mesh_counts: Vec<String> = chunk
        .meshes
        .iter()
        .map(|mesh| {
            format!(
                "[{}, {}, {}]",
                mesh.vertices.len(),
                mesh.records.len(),
                mesh.nodes.len() / 32
            )
        })
        .collect();
    let identifiers: Vec<String> = identifiers
        .iter()
        .map(|id| python_string(&format!("0x{id:016X}")))
        .collect();
    let triangles: usize = chunk.meshes.iter().map(|mesh| mesh.records.len()).sum();
    let spheres = chunk
        .rounds
        .iter()
        .filter(|(_, shape)| matches!(shape, Shape::Sphere(..)))
        .count();
    let mut fields = vec![
        ("capsules", (chunk.rounds.len() - spheres).to_string()),
        ("chunk", python_string(&format!("0x{:016X}", source.chunk))),
        ("ckey", python_string(&source.ckey)),
        ("hulls", chunk.hulls.len().to_string()),
        ("identifiers", format!("[{}]", identifiers.join(", "))),
        ("map", python_string(&format!("0x{:016X}", source.map))),
        ("meshes", format!("[{}]", mesh_counts.join(", "))),
        ("models", models.to_string()),
        ("name", python_string(name)),
        ("placements", placements.to_string()),
        ("props", source.props.to_string()),
        ("spheres", spheres.to_string()),
        ("triangles", triangles.to_string()),
    ];
    if source.geometry == Geometry::Rays {
        fields.extend([
            ("category_mask", ALL_CATEGORIES.to_string()),
            ("geometry", python_string(RAY_GEOMETRY)),
            ("prop_scope", python_string(RAY_PROP_SCOPE)),
        ]);
        fields.sort_unstable_by_key(|(key, _)| *key);
    }
    let items: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("\"{key}\": {value}"))
        .collect();
    format!("{{{}}}", items.join(", "))
}

/// A JSON string as Python's `json.dumps` writes it (`ensure_ascii`).
fn python_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod ported_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_escape_like_python_json() {
        assert_eq!(
            python_string("Estádio das Rãs"),
            r#""Est\u00e1dio das R\u00e3s""#
        );
        assert_eq!(python_string("a\"b\\c\u{1}"), r#""a\"b\\c\u0001""#);
        assert_eq!(python_string("😀"), r#""\ud83d\ude00""#);
    }
}
