//! Prepared static collision geometry for retail build 104319.
//!
//! Version 9 keeps every native shape descriptor word a scene query reads
//! (`0x7FF789D044F0`): the body category (proxy `+144`), the admission mask
//! (`+146`), the low material and high surface words of solids and of every
//! triangle (`0x7FF789CF3B20` copies triangle `+24/+26`), the chunk's
//! sphere and capsule tables, and each mesh's native BVH nodes (32 bytes:
//! bounds, child offset or first triangle, mask, split axis, leaf count),
//! with a JSON header and zlib-packed shapes. Earlier versions dropped them
//! and are rejected rather than read with invented zeros. Construction of
//! contact worlds and spatial queries follows loading.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use flate2::read::ZlibDecoder;
use serde::{Deserialize, Deserializer, de};
use serde_json::Value;

pub const MAGIC: &[u8; 8] = b"OW174COL";
/// Native descriptor words, chunk round tables and mesh BVHs, without the
/// props that can break (the scene owns those, `lucy_assets` `props`).
pub const VERSION: u32 = 9;
pub const RAY_GEOMETRY: &str = "expanded-static-rays";
pub const RAY_PROP_SCOPE: &str = "indexed-static-models";
pub const RAY_ROOT_PROP_SCOPE: &str = "indexed-and-authenticated-roots";
pub const ALL_CATEGORIES: u16 = 0xffff;

const MAX_HEADER_BYTES: usize = 1 << 20;
const MAX_COMPRESSED_BYTES: u64 = 128 << 20;
const MAX_GEOMETRY_BYTES: usize = 128 << 20;
const MAX_TOP_LEVEL_RECORDS: usize = 1 << 16;
const MAX_MODEL_SHAPES: usize = 1 << 16;

#[derive(Debug)]
pub enum CacheError {
    Io(io::Error),
    Magic,
    Version(u32),
    HeaderLength(u32),
    Header(serde_json::Error),
    CountLimit,
    Compression(io::Error),
    GeometryLimit,
    TruncatedGeometry,
    InvalidGeometry(&'static str),
    RayUsedForMovement,
    RayIdentity(u64),
    RayPropIdentity(u64),
}

impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => fmt::Display::fmt(error, f),
            Self::Magic => f.write_str("not a collision cache file"),
            Self::Version(version) => write!(f, "cache version {version}, expected {VERSION}"),
            Self::HeaderLength(length) => write!(f, "invalid collision header length {length}"),
            Self::Header(error) => write!(f, "invalid collision header: {error}"),
            Self::CountLimit => f.write_str("collision cache has too many records"),
            Self::Compression(error) => write!(f, "invalid collision payload: {error}"),
            Self::GeometryLimit => f.write_str("collision payload exceeds the geometry limit"),
            Self::TruncatedGeometry => f.write_str("truncated collision geometry"),
            Self::InvalidGeometry(reason) => write!(f, "invalid collision geometry: {reason}"),
            Self::RayUsedForMovement => {
                f.write_str("a ray geometry cache cannot be loaded as a movement world")
            }
            Self::RayIdentity(map) => {
                write!(f, "expanded ray geometry does not match map {map:#x}")
            }
            Self::RayPropIdentity(map) => {
                write!(
                    f,
                    "expanded ray prop provenance does not match map {map:#x}"
                )
            }
        }
    }
}

impl Error for CacheError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) | Self::Compression(error) => Some(error),
            Self::Header(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for CacheError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct CacheHeader {
    #[serde(default)]
    pub name: String,
    /// Vertex, triangle and BVH node counts of each core mesh.
    pub meshes: Vec<[usize; 3]>,
    pub hulls: usize,
    /// The chunk's sphere and capsule tables (`0x7FF78AA51DA0` slots 0/1).
    pub spheres: usize,
    pub capsules: usize,
    pub models: usize,
    pub placements: usize,
    #[serde(deserialize_with = "hex_identifiers")]
    pub identifiers: Vec<u64>,
    /// The input catalog's provenance fields, retained without reinterpretation.
    #[serde(flatten)]
    pub source: BTreeMap<String, Value>,
}

fn hex_identifiers<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<u64>, D::Error> {
    Vec::<String>::deserialize(input)?
        .into_iter()
        .map(|id| {
            let hex = id
                .strip_prefix("0x")
                .or_else(|| id.strip_prefix("0X"))
                .unwrap_or(&id);
            u64::from_str_radix(hex, 16).map_err(de::Error::custom)
        })
        .collect()
}

/// Identity from the external runtime's collision and prop catalogs.
#[derive(Clone, Copy, Debug)]
pub struct RayCacheIdentity<'a> {
    pub map_guid: u64,
    pub collision_ckey: &'a str,
    pub placement_ckey: Option<&'a str>,
    /// If specified, require the exact authenticated prop-record catalog digest.
    pub prop_records_sha256: Option<&'a str>,
}

pub fn chunk_guid(map_guid: u64) -> u64 {
    0x0dd0_0011_0000_0000 | (map_guid & u64::from(u32::MAX))
}

impl CacheHeader {
    pub fn placement_groups(&self, identifiers: &BTreeSet<u64>) -> BTreeSet<u16> {
        let mut groups = BTreeSet::from([0]);
        for (index, identifier) in self.identifiers.iter().enumerate() {
            if identifiers.contains(identifier) {
                if let Ok(group) = u16::try_from(index + 1) {
                    groups.insert(group);
                }
            }
        }
        groups
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.source.get(key).and_then(Value::as_str)
    }

    pub fn check_movement(&self) -> Result<(), CacheError> {
        if self.text("geometry") == Some(RAY_GEOMETRY) {
            return Err(CacheError::RayUsedForMovement);
        }
        Ok(())
    }

    pub fn check_ray(&self, identity: RayCacheIdentity<'_>) -> Result<(), CacheError> {
        let map = identity.map_guid;
        let scope = self.text("prop_scope");
        if self.text("geometry") != Some(RAY_GEOMETRY)
            || self.source.get("category_mask").and_then(Value::as_u64)
                != Some(u64::from(ALL_CATEGORIES))
            || !matches!(scope, Some(RAY_PROP_SCOPE | RAY_ROOT_PROP_SCOPE))
            || self.text("map") != Some(&format!("0x{map:016X}"))
            || self.text("chunk") != Some(&format!("0x{:016X}", chunk_guid(map)))
            || self.text("ckey") != Some(identity.collision_ckey)
        {
            return Err(CacheError::RayIdentity(map));
        }
        if scope == Some(RAY_ROOT_PROP_SCOPE) {
            let digest = self.text("prop_records_sha256").filter(|digest| {
                digest.len() == 64
                    && digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            });
            if identity.placement_ckey.is_none()
                || self.text("prop_placement_ckey") != identity.placement_ckey
                || digest.is_none()
                || identity
                    .prop_records_sha256
                    .is_some_and(|required| digest != Some(required))
            {
                return Err(CacheError::RayPropIdentity(map));
            }
        } else if identity.prop_records_sha256.is_some() {
            return Err(CacheError::RayPropIdentity(map));
        }
        Ok(())
    }
}

pub fn read_header(input: &mut impl Read) -> Result<CacheHeader, CacheError> {
    read_versioned_header(input).map(|(_, header)| header)
}

/// The file's version ([`VERSION`]) and header.
fn read_versioned_header(input: &mut impl Read) -> Result<(u32, CacheHeader), CacheError> {
    let mut prefix = [0; 16];
    if let Err(error) = input.read_exact(&mut prefix) {
        return Err(if error.kind() == io::ErrorKind::UnexpectedEof {
            CacheError::Magic
        } else {
            CacheError::Io(error)
        });
    }
    if &prefix[..8] != MAGIC {
        return Err(CacheError::Magic);
    }
    let version = u32::from_le_bytes(prefix[8..12].try_into().unwrap());
    if version != VERSION {
        return Err(CacheError::Version(version));
    }
    let length = u32::from_le_bytes(prefix[12..].try_into().unwrap());
    if length == 0 || length as usize > MAX_HEADER_BYTES {
        return Err(CacheError::HeaderLength(length));
    }
    let mut text = vec![0; length as usize];
    input.read_exact(&mut text)?;
    let header: CacheHeader = serde_json::from_slice(&text).map_err(CacheError::Header)?;
    if [
        header.meshes.len(),
        header.hulls,
        header.spheres,
        header.capsules,
        header.models,
        header.placements,
    ]
    .into_iter()
    .any(|count| count > MAX_TOP_LEVEL_RECORDS)
        || header.identifiers.len() > usize::from(u16::MAX)
    {
        return Err(CacheError::CountLimit);
    }
    Ok((version, header))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Triangle {
    pub corners: [i32; 3],
    /// Additional vertices for the adjacent faces. -1 means no wing.
    pub wings: [i32; 3],
    pub mask: u16,
    /// The native high property word (triangle `+26`).
    pub surface: u16,
    /// The native low property word (triangle `+24`), resolved through the
    /// owner's material look when the source slot was negative.
    pub material: u16,
}

impl Triangle {
    /// A scene hit's property dword (`0x7FF78AA60950` result `+60/+62`).
    pub fn properties(&self) -> u32 {
        u32::from(self.material) | u32::from(self.surface) << 16
    }
}

/// A native mesh BVH node (32 bytes, `0x7FF789CF3B20`): bounds, then for a
/// leaf (`count > 0`) its first triangle, else the offset in nodes from
/// this node to its second child (the first child is the next node).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BvhNode {
    pub low: [f32; 3],
    pub high: [f32; 3],
    pub index: i32,
    pub mask: u16,
    pub axis: u8,
    pub count: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<Triangle>,
    /// The native BVH in node order; empty when the triangles were filtered
    /// (the movement cache), so leaf ranges no longer name them.
    pub nodes: Vec<BvhNode>,
    /// The native body category (proxy `+144`): 1, or 0x800 for a chunk
    /// sensor mesh; a model mesh's from its holder.
    pub body: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HalfEdge {
    pub twin: i8,
    pub origin: u8,
    pub face: u8,
    pub next: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hull {
    /// The native body category (proxy `+144`).
    pub body: u16,
    pub mask: u16,
    pub material: u16,
    pub surface_flags: u16,
    pub centroid: [f32; 3],
    pub vertices: Vec<[f32; 3]>,
    pub planes: Vec<[f32; 4]>,
    pub faces: Vec<u8>,
    pub half_edges: Vec<HalfEdge>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Sphere {
        body: u16,
        mask: u16,
        material: u16,
        surface_flags: u16,
        center: [f32; 3],
        radius: f32,
    },
    Capsule {
        body: u16,
        mask: u16,
        material: u16,
        surface_flags: u16,
        a: [f32; 3],
        b: [f32; 3],
        radius: f32,
    },
    Hull(Hull),
    Mesh {
        mask: u16,
        mesh: Mesh,
    },
}

impl Shape {
    /// Native query highword for solids. Meshes retain it per triangle.
    pub fn surface_flags(&self) -> Option<u16> {
        self.properties()
            .map(|properties| (properties >> 16) as u16)
    }

    /// A solid's scene-hit property dword (proxy `+162/+164`, which
    /// `0x7FF789D22360` copies over a nonmesh hit). Meshes keep theirs per
    /// triangle.
    pub fn properties(&self) -> Option<u32> {
        let pair = |material: u16, flags: u16| Some(u32::from(material) | u32::from(flags) << 16);
        match self {
            Self::Sphere {
                material,
                surface_flags,
                ..
            }
            | Self::Capsule {
                material,
                surface_flags,
                ..
            } => pair(*material, *surface_flags),
            Self::Hull(hull) => pair(hull.material, hull.surface_flags),
            Self::Mesh { .. } => None,
        }
    }

    /// The native body category (proxy `+144`).
    pub fn body(&self) -> u16 {
        match self {
            Self::Sphere { body, .. } | Self::Capsule { body, .. } => *body,
            Self::Hull(hull) => hull.body,
            Self::Mesh { mesh, .. } => mesh.body,
        }
    }

    /// The native admission mask (proxy `+146`): `0x7FF789D044F0` replaces
    /// a mesh's with its BVH root's mask (none without a root).
    pub fn admission(&self) -> u16 {
        match self {
            Self::Sphere { mask, .. } | Self::Capsule { mask, .. } => *mask,
            Self::Hull(hull) => hull.mask,
            Self::Mesh { mask, mesh } => mesh.admission(*mask),
        }
    }
}

impl Mesh {
    /// The admission mask of a mesh whose holder says `holder`: its BVH
    /// root's when the BVH is retained.
    pub fn admission(&self, holder: u16) -> u16 {
        self.nodes.first().map_or(holder, |root| root.mask)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub model: u32,
    pub group: u16,
    pub translation: [f32; 3],
    pub scale: [f32; 3],
    pub rotation: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct CollisionCache {
    pub header: CacheHeader,
    pub meshes: Vec<Mesh>,
    pub hulls: Vec<Hull>,
    /// The chunk's spheres, then its capsules.
    pub rounds: Vec<Shape>,
    pub models: Vec<Vec<Shape>>,
    pub placements: Vec<Placement>,
}

pub fn load_cache(path: impl AsRef<Path>) -> Result<CollisionCache, CacheError> {
    read_cache(BufReader::new(File::open(path)?))
}

pub fn read_cache(mut input: impl Read) -> Result<CollisionCache, CacheError> {
    let (version, header) = read_versioned_header(&mut input)?;
    decode(input, version, header)
}

pub fn read_movement_cache(mut input: impl Read) -> Result<CollisionCache, CacheError> {
    let (version, header) = read_versioned_header(&mut input)?;
    header.check_movement()?;
    decode(input, version, header)
}

pub fn read_ray_cache(
    mut input: impl Read,
    identity: RayCacheIdentity<'_>,
) -> Result<CollisionCache, CacheError> {
    let (version, header) = read_versioned_header(&mut input)?;
    header.check_ray(identity)?;
    decode(input, version, header)
}

fn decode(
    input: impl Read,
    version: u32,
    header: CacheHeader,
) -> Result<CollisionCache, CacheError> {
    let mut payload = Vec::new();
    let mut compressed = input.take(MAX_COMPRESSED_BYTES + 1);
    debug_assert_eq!(version, VERSION);
    let decoder = ZlibDecoder::new(&mut compressed);
    decoder
        .take((MAX_GEOMETRY_BYTES + 1) as u64)
        .read_to_end(&mut payload)
        .map_err(CacheError::Compression)?;
    if payload.len() > MAX_GEOMETRY_BYTES || compressed.limit() == 0 {
        return Err(CacheError::GeometryLimit);
    }
    geometry(header, &payload)
}

struct Geometry<'a>(&'a [u8]);

impl<'a> Geometry<'a> {
    fn require(&self, size: usize) -> Result<(), CacheError> {
        if size > self.0.len() {
            return Err(CacheError::TruncatedGeometry);
        }
        Ok(())
    }

    fn take(&mut self, size: usize) -> Result<&'a [u8], CacheError> {
        let (head, tail) = self
            .0
            .split_at_checked(size)
            .ok_or(CacheError::TruncatedGeometry)?;
        self.0 = tail;
        Ok(head)
    }

    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], CacheError> {
        Ok(self.take(N)?.try_into().unwrap())
    }

    fn u8(&mut self) -> Result<u8, CacheError> {
        Ok(self.bytes::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, CacheError> {
        Ok(u16::from_le_bytes(self.bytes()?))
    }

    fn u32(&mut self) -> Result<u32, CacheError> {
        Ok(u32::from_le_bytes(self.bytes()?))
    }

    fn f32(&mut self) -> Result<f32, CacheError> {
        Ok(f32::from_le_bytes(self.bytes()?))
    }

    fn point(&mut self) -> Result<[f32; 3], CacheError> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }

    fn quad(&mut self) -> Result<[f32; 4], CacheError> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }

    fn mesh(
        &mut self,
        vertex_count: usize,
        triangle_count: usize,
        node_count: usize,
    ) -> Result<Mesh, CacheError> {
        self.require(mesh_bytes(vertex_count, triangle_count, node_count))?;
        // The check above covers every field: the mesh is read in slices.
        let vertices = self
            .take(12 * vertex_count)?
            .chunks_exact(12)
            .map(|point| std::array::from_fn(|axis| f32::from_le_bytes(word(point, axis))))
            .collect();
        let records = self.take(24 * triangle_count)?;
        let masks = self.take(2 * triangle_count)?;
        let surfaces = self.take(2 * triangle_count)?;
        let materials = self.take(2 * triangle_count)?;
        let half = |bytes: &[u8], index: usize| {
            u16::from_le_bytes([bytes[2 * index], bytes[2 * index + 1]])
        };
        let valid = |index| usize::try_from(index).is_ok_and(|index| index < vertex_count);
        let mut triangles = Vec::with_capacity(triangle_count);
        for (number, record) in records.chunks_exact(24).enumerate() {
            let corners: [i32; 3] = std::array::from_fn(|n| i32::from_le_bytes(word(record, n)));
            let wings: [i32; 3] = std::array::from_fn(|n| i32::from_le_bytes(word(record, 3 + n)));
            if !corners.into_iter().all(valid)
                || !wings.into_iter().all(|index| index == -1 || valid(index))
            {
                return Err(CacheError::InvalidGeometry(
                    "triangle vertex index out of range",
                ));
            }
            triangles.push(Triangle {
                corners,
                wings,
                mask: half(masks, number),
                surface: half(surfaces, number),
                material: half(materials, number),
            });
        }
        let nodes = bvh_nodes(self.take(32 * node_count)?, triangle_count)?;
        Ok(Mesh {
            vertices,
            triangles,
            nodes,
            body: self.u16()?,
        })
    }

    fn hull(&mut self) -> Result<Hull, CacheError> {
        let body = self.u16()?;
        let mask = self.u16()?;
        let vertex_count = usize::from(self.u16()?);
        let face_count = usize::from(self.u16()?);
        let edge_count = usize::from(self.u16()?);
        let material = self.u16()?;
        let surface_flags = self.u16()?;
        self.require(12 + 12 * vertex_count + 17 * face_count + 4 * edge_count)?;
        let centroid = self.point()?;
        let vertices = (0..vertex_count)
            .map(|_| self.point())
            .collect::<Result<_, _>>()?;
        let planes = (0..face_count)
            .map(|_| self.quad())
            .collect::<Result<_, _>>()?;
        let faces = self.take(face_count)?.to_vec();
        if faces.iter().any(|&edge| usize::from(edge) >= edge_count) {
            return Err(CacheError::InvalidGeometry(
                "hull face points outside its edges",
            ));
        }
        let mut half_edges = Vec::with_capacity(edge_count);
        for _ in 0..edge_count {
            let [twin, origin, face, next] = self.bytes()?;
            if usize::from(origin) >= vertex_count
                || usize::from(face) >= face_count
                || usize::from(next) >= edge_count
            {
                return Err(CacheError::InvalidGeometry("hull edge index out of range"));
            }
            half_edges.push(HalfEdge {
                twin: twin as i8,
                origin,
                face,
                next,
            });
        }
        Ok(Hull {
            body,
            mask,
            material,
            surface_flags,
            centroid,
            vertices,
            planes,
            faces,
            half_edges,
        })
    }

    fn shape(&mut self) -> Result<Shape, CacheError> {
        Ok(match self.u8()? {
            0 => Shape::Sphere {
                body: self.u16()?,
                mask: self.u16()?,
                material: self.u16()?,
                surface_flags: self.u16()?,
                center: self.point()?,
                radius: self.f32()?,
            },
            1 => Shape::Capsule {
                body: self.u16()?,
                mask: self.u16()?,
                material: self.u16()?,
                surface_flags: self.u16()?,
                a: self.point()?,
                b: self.point()?,
                radius: self.f32()?,
            },
            2 => Shape::Hull(self.hull()?),
            3 => {
                let mask = self.u16()?;
                let vertex_count = self.u32()? as usize;
                let triangle_count = self.u32()? as usize;
                let node_count = self.u32()? as usize;
                Shape::Mesh {
                    mask,
                    mesh: self.mesh(vertex_count, triangle_count, node_count)?,
                }
            }
            _ => return Err(CacheError::InvalidGeometry("unknown model shape kind")),
        })
    }

    fn model(&mut self, remaining_shapes: &mut usize) -> Result<Vec<Shape>, CacheError> {
        let count = usize::from(self.u16()?);
        if count > *remaining_shapes {
            return Err(CacheError::CountLimit);
        }
        self.require(MIN_SHAPE_BYTES * count)?;
        let model = (0..count).map(|_| self.shape()).collect::<Result<_, _>>()?;
        *remaining_shapes -= count;
        Ok(model)
    }

    fn placement(
        &mut self,
        model_count: usize,
        identifier_count: usize,
    ) -> Result<Placement, CacheError> {
        let model = self.u32()?;
        let group = self.u16()?;
        if model as usize >= model_count || usize::from(group) > identifier_count {
            return Err(CacheError::InvalidGeometry(
                "placement model or group index out of range",
            ));
        }
        Ok(Placement {
            model,
            group,
            translation: self.point()?,
            scale: self.point()?,
            rotation: self.quad()?,
        })
    }
}

/// A mesh's native BVH from its 32-byte node records (`STU_537E56E4`
/// `m_nodes`, as `0x7FF789CF3B20` reads them: bounds, child offset or
/// first triangle, mask, split axis, leaf count), checked against the
/// mesh's `triangle_count` and the node count so that a walk stays inside.
pub fn bvh_nodes(raw: &[u8], triangle_count: usize) -> Result<Vec<BvhNode>, CacheError> {
    if raw.len() % 32 != 0 {
        return Err(CacheError::InvalidGeometry("BVH nodes are 32 bytes"));
    }
    let node_count = raw.len() / 32;
    let mut nodes = Vec::with_capacity(node_count);
    for (number, node) in raw.chunks_exact(32).enumerate() {
        let float = |index| f32::from_le_bytes(word(node, index));
        let node = BvhNode {
            low: [float(0), float(1), float(2)],
            high: [float(3), float(4), float(5)],
            index: i32::from_le_bytes(word(node, 6)),
            mask: u16::from_le_bytes([node[28], node[29]]),
            axis: node[30],
            count: node[31],
        };
        let in_range = if node.count > 0 {
            usize::try_from(node.index)
                .is_ok_and(|first| first + usize::from(node.count) <= triangle_count)
        } else {
            // Children follow their parent: the first is the next node.
            node.axis < 3
                && number + 1 < node_count
                && usize::try_from(node.index)
                    .is_ok_and(|offset| offset > 1 && number + offset < node_count)
        };
        if !in_range {
            return Err(CacheError::InvalidGeometry("BVH node out of range"));
        }
        nodes.push(node);
    }
    Ok(nodes)
}

/// The `index`-th four bytes of `bytes`.
fn word(bytes: &[u8], index: usize) -> [u8; 4] {
    let at = 4 * index;
    [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
}

/// A mesh shape's kind, holder mask, three counts and body: the smallest
/// shape record.
const MIN_SHAPE_BYTES: usize = 17;
/// A hull record without vertices, faces or edges.
const MIN_HULL_BYTES: usize = 26;
/// A sphere record.
const SPHERE_BYTES: usize = 25;

fn mesh_bytes(vertices: usize, triangles: usize, nodes: usize) -> usize {
    vertices
        .saturating_mul(12)
        .saturating_add(triangles.saturating_mul(30))
        .saturating_add(nodes.saturating_mul(32))
        .saturating_add(2)
}

fn geometry(header: CacheHeader, payload: &[u8]) -> Result<CollisionCache, CacheError> {
    let mut raw = Geometry(payload);
    let rounds = header.spheres + header.capsules;
    let minimum = header.meshes.iter().fold(
        MIN_HULL_BYTES * header.hulls
            + SPHERE_BYTES * rounds
            + 2 * header.models
            + 46 * header.placements,
        |sum, &[vertices, triangles, nodes]| {
            sum.saturating_add(mesh_bytes(vertices, triangles, nodes))
        },
    );
    raw.require(minimum)?;
    let meshes = header
        .meshes
        .iter()
        .map(|&[v, t, n]| raw.mesh(v, t, n))
        .collect::<Result<_, _>>()?;
    let hulls = (0..header.hulls)
        .map(|_| raw.hull())
        .collect::<Result<_, _>>()?;
    let rounds = (0..rounds)
        .map(|number| {
            let shape = raw.shape()?;
            match (&shape, number < header.spheres) {
                (Shape::Sphere { .. }, true) | (Shape::Capsule { .. }, false) => Ok(shape),
                _ => Err(CacheError::InvalidGeometry(
                    "chunk rounds are its spheres, then its capsules",
                )),
            }
        })
        .collect::<Result<_, _>>()?;
    let mut remaining_shapes = MAX_MODEL_SHAPES;
    let models = (0..header.models)
        .map(|_| raw.model(&mut remaining_shapes))
        .collect::<Result<_, _>>()?;
    let placements = (0..header.placements)
        .map(|_| raw.placement(header.models, header.identifiers.len()))
        .collect::<Result<_, _>>()?;
    if !raw.0.is_empty() {
        return Err(CacheError::InvalidGeometry(
            "trailing bytes after placements",
        ));
    }
    Ok(CollisionCache {
        header,
        meshes,
        hulls,
        rounds,
        models,
        placements,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn encode_header(version: u32, header: &Value) -> Vec<u8> {
        let text = serde_json::to_vec(header).unwrap();
        [
            MAGIC.as_slice(),
            &version.to_le_bytes(),
            &(text.len() as u32).to_le_bytes(),
            &text,
        ]
        .concat()
    }

    fn header() -> Value {
        json!({
            "name": "synthetic",
            "meshes": [[3, 1, 1]],
            "hulls": 1,
            "spheres": 1,
            "capsules": 1,
            "models": 1,
            "placements": 2,
            "identifiers": ["0x0000000000001234"],
            "triangles": 1,
        })
    }

    fn floats(out: &mut Vec<u8>, values: &[f32]) {
        values
            .iter()
            .for_each(|value| out.extend(value.to_le_bytes()));
    }

    fn halves(out: &mut Vec<u8>, values: &[u16]) {
        values
            .iter()
            .for_each(|value| out.extend(value.to_le_bytes()));
    }

    fn words(out: &mut Vec<u8>, values: &[i32]) {
        values
            .iter()
            .for_each(|value| out.extend(value.to_le_bytes()));
    }

    fn put_mesh(out: &mut Vec<u8>) {
        floats(out, &[0.0, -0.0, 1.0, 2.0, 3.0, 4.0, -5.0, 6.0, 7.0]);
        words(out, &[2, 1, 0, 1, -1, -1]);
        // Mask, surface and material word of the one triangle.
        halves(out, &[0x2008, 0x1234, 0x0005]);
        // One leaf BVH node: bounds, first triangle, mask, axis, count.
        floats(out, &[-5.0, -0.0, 1.0, 2.0, 6.0, 7.0]);
        words(out, &[0]);
        halves(out, &[0x2008]);
        out.extend([0, 1]);
        halves(out, &[1]);
    }

    fn put_hull(out: &mut Vec<u8>) {
        // Body, mask, vertex/face/edge counts, material, surface flags.
        halves(out, &[1, 0x10, 3, 1, 3, 0x0011, 0x3456]);
        floats(out, &[2.0, 3.0, 4.0]);
        floats(out, &[0.0, -0.0, 1.0, 2.0, 3.0, 4.0, -5.0, 6.0, 7.0]);
        floats(out, &[0.0, 1.0, 0.0, -2.0]);
        out.push(0);
        out.extend([0xff, 0, 0, 1, 0xff, 1, 0, 2, 0xff, 2, 0, 0]);
    }

    /// The v8 payload written field by field: the original Python
    /// fixture's geometry, float bits and order, with the native words v8
    /// adds (bodies, materials, a BVH node, the chunk's round tables).
    fn fixture() -> Vec<u8> {
        use std::io::Write;
        let mut out = Vec::new();
        put_mesh(&mut out);
        put_hull(&mut out);
        // The chunk's sensor sphere, then its capsule.
        out.push(0);
        halves(&mut out, &[0x800, 0x18, 0x0007, 0x0021]);
        floats(&mut out, &[4.0, 5.0, 6.0, 1.5]);
        out.push(1);
        halves(&mut out, &[1, 0x1fdf, 0x0009, 0x0040]);
        floats(&mut out, &[0.0, 1.0, 0.0, 0.0, 3.0, 0.0, 0.75]);
        // One model of four shapes.
        halves(&mut out, &[4]);
        out.push(0);
        halves(&mut out, &[1, 8, 0x0102, 0x4567]);
        floats(&mut out, &[1.0, 2.0, 3.0, 0.5]);
        out.push(1);
        halves(&mut out, &[1, 16, 0x0203, 0x5678]);
        floats(&mut out, &[1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 0.25]);
        out.push(2);
        put_hull(&mut out);
        out.push(3);
        halves(&mut out, &[0x18]);
        words(&mut out, &[3, 1, 1]);
        put_mesh(&mut out);
        for (group, translation, scale, rotation) in [
            (0, [1.0, 2.0, 3.0], 1.0, [0.0, 0.0, 0.0, 1.0]),
            (1, [3.0, 2.0, 1.0], 2.0, [0.0, 1.0, 0.0, 0.0]),
        ] {
            words(&mut out, &[0]);
            halves(&mut out, &[group]);
            floats(&mut out, &translation);
            floats(&mut out, &[scale; 3]);
            floats(&mut out, &rotation);
        }
        let mut packed =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        packed.write_all(&out).unwrap();
        packed.finish().unwrap()
    }

    #[test]
    fn reads_query_flags_without_changing_float_bits_or_order() {
        let blob = [encode_header(VERSION, &header()), fixture()].concat();
        let cache = read_movement_cache(blob.as_slice()).unwrap();
        let mesh = &cache.meshes[0];
        assert_eq!(cache.header.name, "synthetic");
        assert_eq!(
            cache.header.placement_groups(&BTreeSet::new()),
            BTreeSet::from([0])
        );
        assert_eq!(
            cache.header.placement_groups(&BTreeSet::from([0x1234])),
            BTreeSet::from([0, 1])
        );
        assert_eq!(
            mesh.vertices[0].map(f32::to_bits),
            [0, 0x8000_0000, 0x3f80_0000]
        );
        assert_eq!(mesh.vertices[1..], [[2.0, 3.0, 4.0], [-5.0, 6.0, 7.0]]);
        assert_eq!(
            mesh.triangles,
            [Triangle {
                corners: [2, 1, 0],
                wings: [1, -1, -1],
                mask: 0x2008,
                surface: 0x1234,
                material: 0x0005,
            }]
        );
        assert_eq!(mesh.triangles[0].properties(), 0x1234_0005);
        assert_eq!(
            mesh.nodes,
            [BvhNode {
                low: [-5.0, -0.0, 1.0],
                high: [2.0, 6.0, 7.0],
                index: 0,
                mask: 0x2008,
                axis: 0,
                count: 1,
            }]
        );
        assert_eq!(mesh.body, 1);
        // The BVH root's mask replaces the holder's (`0x7FF789D044F0`).
        assert_eq!(mesh.admission(0x18), 0x2008);
        let hull = &cache.hulls[0];
        assert_eq!((hull.body, hull.mask, hull.material), (1, 0x10, 0x0011));
        assert_eq!(hull.surface_flags, 0x3456);
        assert_eq!(hull.centroid, [2.0, 3.0, 4.0]);
        assert_eq!(hull.planes, [[0.0, 1.0, 0.0, -2.0]]);
        assert_eq!(hull.faces, [0]);
        assert_eq!(
            hull.half_edges[0],
            HalfEdge {
                twin: -1,
                origin: 0,
                face: 0,
                next: 1
            }
        );
        assert_eq!(
            cache.rounds,
            [
                Shape::Sphere {
                    body: 0x800,
                    mask: 0x18,
                    material: 0x0007,
                    surface_flags: 0x0021,
                    center: [4.0, 5.0, 6.0],
                    radius: 1.5
                },
                Shape::Capsule {
                    body: 1,
                    mask: 0x1fdf,
                    material: 0x0009,
                    surface_flags: 0x0040,
                    a: [0.0, 1.0, 0.0],
                    b: [0.0, 3.0, 0.0],
                    radius: 0.75
                },
            ]
        );
        assert_eq!(
            cache.models[0],
            [
                Shape::Sphere {
                    body: 1,
                    mask: 8,
                    material: 0x0102,
                    surface_flags: 0x4567,
                    center: [1.0, 2.0, 3.0],
                    radius: 0.5
                },
                Shape::Capsule {
                    body: 1,
                    mask: 16,
                    material: 0x0203,
                    surface_flags: 0x5678,
                    a: [1.0, 1.5, 2.0],
                    b: [3.0, 4.0, 5.0],
                    radius: 0.25
                },
                Shape::Hull(hull.clone()),
                Shape::Mesh {
                    mask: 0x18,
                    mesh: mesh.clone()
                },
            ]
        );
        assert_eq!(
            cache.models[0]
                .iter()
                .map(Shape::properties)
                .collect::<Vec<_>>(),
            [
                Some(0x4567_0102),
                Some(0x5678_0203),
                Some(0x3456_0011),
                None
            ]
        );
        assert_eq!(cache.models[0][3].admission(), 0x2008);
        assert_eq!(
            cache.placements[0],
            Placement {
                model: 0,
                group: 0,
                translation: [1.0, 2.0, 3.0],
                scale: [1.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
            }
        );
        assert_eq!(
            cache.placements[1],
            Placement {
                model: 0,
                group: 1,
                translation: [3.0, 2.0, 1.0],
                scale: [2.0; 3],
                rotation: [0.0, 1.0, 0.0, 0.0],
            }
        );
    }

    #[test]
    fn rejects_other_versions_oversize_headers_and_truncated_compression() {
        for version in [2, 3, 4, 5, 6, 7, 8, 10] {
            let blob = encode_header(version, &header());
            assert!(
                matches!(read_cache(blob.as_slice()), Err(CacheError::Version(found)) if found == version)
            );
        }
        let mut blob = encode_header(VERSION, &header());
        blob[12..16].copy_from_slice(&(MAX_HEADER_BYTES as u32 + 1).to_le_bytes());
        assert!(matches!(
            read_cache(blob.as_slice()),
            Err(CacheError::HeaderLength(_))
        ));
        let mut metadata = header();
        metadata["placements"] = json!(MAX_TOP_LEVEL_RECORDS + 1);
        let blob = encode_header(VERSION, &metadata);
        assert!(matches!(
            read_cache(blob.as_slice()),
            Err(CacheError::CountLimit)
        ));

        let mut blob = [encode_header(VERSION, &header()), fixture()].concat();
        blob.truncate(blob.len() - 6);
        assert!(matches!(
            read_cache(blob.as_slice()),
            Err(CacheError::Compression(_))
        ));
    }

    #[test]
    fn geometry_checks_references_and_lengths_before_allocating() {
        let mut raw = Geometry(&[0; 64]);
        assert!(matches!(
            raw.mesh(usize::MAX, 1, 0),
            Err(CacheError::TruncatedGeometry)
        ));
        let mut raw = [0; 44];
        raw[12] = 2; // First corner of the mesh with just one vertex.
        assert!(matches!(
            Geometry(&raw).mesh(1, 1, 0),
            Err(CacheError::InvalidGeometry(_))
        ));
        // A leaf naming triangle 5 of a one-triangle mesh.
        let mut raw = [0; 76];
        raw[66] = 5;
        raw[73] = 1;
        assert!(matches!(
            Geometry(&raw).mesh(1, 1, 1),
            Err(CacheError::InvalidGeometry("BVH node out of range"))
        ));
        raw[66] = 0;
        assert_eq!(Geometry(&raw).mesh(1, 1, 1).unwrap().nodes.len(), 1);
        assert!(matches!(
            Geometry(&[9; 12]).shape(),
            Err(CacheError::InvalidGeometry(_))
        ));
        assert!(matches!(
            Geometry(&[0; 46]).placement(0, 0),
            Err(CacheError::InvalidGeometry(_))
        ));
    }

    #[test]
    fn only_expected_ray_provenance_can_load_a_sidecar() {
        const MAP: u64 = 0x0800_0000_0000_0688;
        let digest = "ab".repeat(32);
        let mut metadata = header();
        metadata["geometry"] = json!(RAY_GEOMETRY);
        metadata["category_mask"] = json!(ALL_CATEGORIES);
        metadata["prop_scope"] = json!(RAY_ROOT_PROP_SCOPE);
        metadata["map"] = json!("0x0800000000000688");
        metadata["chunk"] = json!("0x0DD0001100000688");
        metadata["ckey"] = json!("core key");
        metadata["prop_placement_ckey"] = json!("prop key");
        metadata["prop_records_sha256"] = json!(digest);
        let blob = [encode_header(VERSION, &metadata), fixture()].concat();
        let required = RayCacheIdentity {
            map_guid: MAP,
            collision_ckey: "core key",
            placement_ckey: Some("prop key"),
            prop_records_sha256: Some(&digest),
        };
        assert!(matches!(
            read_movement_cache(blob.as_slice()),
            Err(CacheError::RayUsedForMovement)
        ));
        assert_eq!(
            read_ray_cache(blob.as_slice(), required)
                .unwrap()
                .placements
                .len(),
            2
        );
        assert!(matches!(
            read_ray_cache(
                blob.as_slice(),
                RayCacheIdentity {
                    map_guid: MAP + 1,
                    ..required
                }
            ),
            Err(CacheError::RayIdentity(_))
        ));
        assert!(matches!(
            read_ray_cache(
                blob.as_slice(),
                RayCacheIdentity {
                    placement_ckey: None,
                    ..required
                }
            ),
            Err(CacheError::RayPropIdentity(_))
        ));
        metadata["prop_records_sha256"] = json!(digest.to_uppercase());
        let blob = encode_header(VERSION, &metadata);
        assert!(matches!(
            read_ray_cache(blob.as_slice(), required),
            Err(CacheError::RayPropIdentity(_))
        ));
    }
}
