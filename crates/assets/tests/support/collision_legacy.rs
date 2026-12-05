//! Test-only projection of the v5/v6 oracle's geometry. Native solid flags,
//! low material words, body categories, round tables and mesh BVHs were not
//! stored in those formats; this representation has no such field (a
//! projected mesh carries them as zero/empty on both sides).

use std::io::Read;

use lucy_physics::collision::cache::{
    self, CacheHeader, CollisionCache, HalfEdge, Mesh, Placement, Triangle,
};

#[derive(Debug, PartialEq)]
pub struct Hull {
    mask: u16,
    centroid: [f32; 3],
    vertices: Vec<[f32; 3]>,
    planes: Vec<[f32; 4]>,
    faces: Vec<u8>,
    half_edges: Vec<HalfEdge>,
}

impl From<cache::Hull> for Hull {
    fn from(hull: cache::Hull) -> Self {
        Self {
            mask: hull.mask,
            centroid: hull.centroid,
            vertices: hull.vertices,
            planes: hull.planes,
            faces: hull.faces,
            half_edges: hull.half_edges,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Shape {
    Sphere {
        mask: u16,
        center: [f32; 3],
        radius: f32,
    },
    Capsule {
        mask: u16,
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

impl From<cache::Shape> for Shape {
    fn from(shape: cache::Shape) -> Self {
        match shape {
            cache::Shape::Sphere {
                mask,
                center,
                radius,
                ..
            } => Self::Sphere {
                mask,
                center,
                radius,
            },
            cache::Shape::Capsule {
                mask, a, b, radius, ..
            } => Self::Capsule { mask, a, b, radius },
            cache::Shape::Hull(hull) => Self::Hull(hull.into()),
            cache::Shape::Mesh { mask, mesh } => Self::Mesh {
                mask,
                mesh: legacy_mesh(mesh),
            },
        }
    }
}

/// A v8 mesh without the fields the legacy formats lacked.
fn legacy_mesh(mut mesh: Mesh) -> Mesh {
    for triangle in &mut mesh.triangles {
        triangle.material = 0;
    }
    mesh.nodes.clear();
    mesh.body = 0;
    mesh
}

pub struct Geometry {
    pub header: CacheHeader,
    pub meshes: Vec<Mesh>,
    pub hulls: Vec<Hull>,
    pub models: Vec<Vec<Shape>>,
    pub placements: Vec<Placement>,
}

impl From<CollisionCache> for Geometry {
    fn from(cache: CollisionCache) -> Self {
        Self {
            header: cache.header,
            meshes: cache.meshes.into_iter().map(legacy_mesh).collect(),
            hulls: cache.hulls.into_iter().map(Into::into).collect(),
            models: cache
                .models
                .into_iter()
                .map(|model| model.into_iter().map(Into::into).collect())
                .collect(),
            placements: cache.placements,
        }
    }
}

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn take(&mut self, count: usize) -> &[u8] {
        let (head, tail) = self.0.split_at(count);
        self.0 = tail;
        head
    }

    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take(2).try_into().unwrap())
    }

    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().unwrap())
    }

    fn floats<const N: usize>(&mut self) -> [f32; N] {
        std::array::from_fn(|_| f32::from_bits(self.u32()))
    }

    fn mesh(&mut self, vertices: usize, triangles: usize) -> Mesh {
        let vertices = (0..vertices).map(|_| self.floats()).collect();
        let records: Vec<([i32; 3], [i32; 3])> = (0..triangles)
            .map(|_| {
                (
                    std::array::from_fn(|_| self.u32() as i32),
                    std::array::from_fn(|_| self.u32() as i32),
                )
            })
            .collect();
        let masks: Vec<u16> = (0..triangles).map(|_| self.u16()).collect();
        let triangles = records
            .into_iter()
            .zip(masks)
            .map(|((corners, wings), mask)| Triangle {
                corners,
                wings,
                mask,
                surface: self.u16(),
                material: 0,
            })
            .collect();
        Mesh {
            vertices,
            triangles,
            nodes: Vec::new(),
            body: 0,
        }
    }

    fn hull(&mut self) -> Hull {
        let mask = self.u16();
        let vertices = self.u16();
        let faces = self.u16();
        let edges = self.u16();
        Hull {
            mask,
            centroid: self.floats(),
            vertices: (0..vertices).map(|_| self.floats()).collect(),
            planes: (0..faces).map(|_| self.floats()).collect(),
            faces: self.take(usize::from(faces)).to_vec(),
            half_edges: (0..edges)
                .map(|_| {
                    let edge = self.take(4);
                    HalfEdge {
                        twin: edge[0] as i8,
                        origin: edge[1],
                        face: edge[2],
                        next: edge[3],
                    }
                })
                .collect(),
        }
    }

    fn shape(&mut self) -> Shape {
        match self.take(1)[0] {
            0 => Shape::Sphere {
                mask: self.u16(),
                center: self.floats(),
                radius: self.floats::<1>()[0],
            },
            1 => Shape::Capsule {
                mask: self.u16(),
                a: self.floats(),
                b: self.floats(),
                radius: self.floats::<1>()[0],
            },
            2 => Shape::Hull(self.hull()),
            3 => {
                let mask = self.u16();
                let vertices = self.u32() as usize;
                let triangles = self.u32() as usize;
                Shape::Mesh {
                    mask,
                    mesh: self.mesh(vertices, triangles),
                }
            }
            kind => panic!("unknown legacy oracle shape {kind}"),
        }
    }
}

pub fn read(data: &[u8]) -> Geometry {
    assert_eq!(&data[..8], cache::MAGIC);
    let version = u32::from_le_bytes(data[8..12].try_into().unwrap());
    assert!(matches!(version, 5 | 6), "legacy oracle version {version}");
    let length = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
    // The legacy header has no round tables or BVH node counts.
    let mut header: serde_json::Value = serde_json::from_slice(&data[16..16 + length]).unwrap();
    for mesh in header["meshes"].as_array_mut().unwrap() {
        mesh.as_array_mut().unwrap().push(0.into());
    }
    header["spheres"] = 0.into();
    header["capsules"] = 0.into();
    let header: CacheHeader = serde_json::from_value(header).unwrap();
    let input = &data[16 + length..];
    let mut payload = Vec::new();
    if version == 5 {
        lzma_rust2::XzReader::new_mem_limit(input, true, 64 * 1024)
            .read_to_end(&mut payload)
            .unwrap();
    } else {
        flate2::read::ZlibDecoder::new(input)
            .read_to_end(&mut payload)
            .unwrap();
    }
    let mut raw = Bytes(&payload);
    let meshes = header
        .meshes
        .iter()
        .map(|&[v, t, _]| raw.mesh(v, t))
        .collect();
    let hulls = (0..header.hulls).map(|_| raw.hull()).collect();
    let models = (0..header.models)
        .map(|_| {
            let count = raw.u16();
            (0..count).map(|_| raw.shape()).collect()
        })
        .collect();
    let placements = (0..header.placements)
        .map(|_| Placement {
            model: raw.u32(),
            group: raw.u16(),
            translation: raw.floats(),
            scale: raw.floats(),
            rotation: raw.floats(),
        })
        .collect();
    assert!(raw.0.is_empty(), "trailing legacy oracle geometry");
    Geometry {
        header,
        meshes,
        hulls,
        models,
        placements,
    }
}
