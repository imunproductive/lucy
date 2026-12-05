//! The collision chunk's format and the cache, on hand-made chunks, ported
//! from `tests/test_game_mover.py::ChunkTests` (`parse_chunk`, `pack` and
//! `World.load` in `ow174/game/collision.py`). The cache is read back with
//! the server's reader, `lucy_physics`.

use std::collections::{BTreeSet, HashMap};

use lucy_physics::{
    collision::{
        cache::{self, CacheError, RayCacheIdentity, read_movement_cache, read_ray_cache},
        scene::CollisionScene,
    },
    contact::{
        math::ContactFrame,
        world::{ContactWorld, StaticGeometry},
    },
};

use super::*;

/// The team proxy categories (`MOVER` in `ow174/game/collision.py`).
const CATEGORY: u16 = 0x18;

/// An axis-aligned box as a polytope the way the engine keeps one: planes
/// facing out, half edge twins side by side (2k, 2k + 1) (`hull_box` in
/// `tests/test_game_mover.py`).
fn hull_box(x: [f32; 2], y: [f32; 2], z: [f32; 2]) -> Hull {
    let corners: Vec<[f32; 3]> = x
        .into_iter()
        .flat_map(|x| y.into_iter().flat_map(move |y| z.map(|z| [x, y, z])))
        .collect();
    let loops: [[u8; 4]; 6] = [
        [0, 1, 3, 2],
        [4, 6, 7, 5],
        [0, 4, 5, 1],
        [2, 3, 7, 6],
        [0, 2, 6, 4],
        [1, 5, 7, 3],
    ];
    let mut pairs: HashMap<(u8, u8), u8> = HashMap::new();
    for corners in loops {
        for k in 0..4 {
            let (a, b) = (corners[k], corners[(k + 1) % 4]);
            if !pairs.contains_key(&(b, a)) && !pairs.contains_key(&(a, b)) {
                pairs.insert((a, b), pairs.len() as u8);
            }
        }
    }
    let half = |a: u8, b: u8| match pairs.get(&(a, b)) {
        Some(&number) => 2 * number,
        None => 2 * pairs[&(b, a)] + 1,
    };
    let mut edges = vec![[0; 4]; 2 * pairs.len()];
    let (mut faces, mut planes) = (Vec::new(), Vec::new());
    for (face, corner) in loops.into_iter().enumerate() {
        let named: [u8; 4] = std::array::from_fn(|k| half(corner[k], corner[(k + 1) % 4]));
        for (k, &number) in named.iter().enumerate() {
            let twin: i8 = if number % 2 == 0 { 1 } else { -1 };
            edges[usize::from(number)] = [twin as u8, corner[k], face as u8, named[(k + 1) % 4]];
        }
        faces.push(named[0]);
        let axis = face / 2;
        let mut plane = [0.0; 4];
        plane[axis] = if face % 2 == 1 { 1.0 } else { -1.0 };
        plane[3] = corners[usize::from(corner[0])][axis] * plane[axis];
        planes.push(plane);
    }
    Hull {
        mask: 0x1FDF,
        material: 0x11,
        surface_flags: 0x24,
        centroid: [0, 1, 2].map(|axis| {
            let [low, high] = [x, y, z][axis];
            (low + high) / 2.0
        }),
        points: corners,
        planes,
        faces,
        half: edges,
    }
}

fn put(out: &mut [u8], at: usize, bytes: &[u8]) {
    out[at..at + bytes.len()].copy_from_slice(bytes);
}

/// A hand-made chunk 0x11: a sensor sphere at x 20 that stops the mover, a
/// capsule at x 30, one polytope cube at x 10..11 and two meshes over the
/// same four vertices, the second (a sensor) holding the first's third
/// triangle again (`ChunkTests.chunk`, with the round tables, materials,
/// sensors and BVHs of format 8). The first mesh's BVH is a root splitting
/// on x over two leaves, the second's one leaf.
fn chunk() -> Vec<u8> {
    let vertices: [[f32; 3]; 4] = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [5.0; 3]];
    let triangles: [([u32; 3], u16, u16, u16); 3] = [
        ([0, 1, 2], 0x1FDF, 0, 3),
        ([0, 1, 3], 0x04C0, 0, 4),
        ([1, 2, 3], 0x1B9F, 1, 0x8005),
    ];
    let cube = hull_box([10.0, 11.0], [0.0, 1.0], [0.0, 1.0]);
    let mut out = vec![0; 48];
    let sphere_at = out.len();
    out.resize(out.len() + 36, 0);
    for (k, value) in [20.0f32, 1.0, 0.0, 0.5].into_iter().enumerate() {
        put(&mut out, sphere_at + 4 * k, &value.to_le_bytes());
    }
    for (k, word) in [0x18u16, 7, 0x21].into_iter().enumerate() {
        put(&mut out, sphere_at + 28 + 2 * k, &word.to_le_bytes());
    }
    out[sphere_at + 34] = 1;
    let capsule_at = out.len();
    out.resize(out.len() + 56, 0);
    for (k, value) in [30.0f32, 0.0, 0.0, 30.0, 2.0, 0.0, 0.25]
        .into_iter()
        .enumerate()
    {
        put(&mut out, capsule_at + 8 + 4 * k, &value.to_le_bytes());
    }
    for (k, word) in [0x1FDFu16, 9, 0x40].into_iter().enumerate() {
        put(&mut out, capsule_at + 48 + 2 * k, &word.to_le_bytes());
    }
    let polytope_at = out.len();
    out.resize(out.len() + 88, 0);
    let verts_at = out.len();
    out.extend(cube.points.iter().flatten().flat_map(|v| v.to_le_bytes()));
    let planes_at = out.len();
    out.extend(cube.planes.iter().flatten().flat_map(|v| v.to_le_bytes()));
    let faces_at = out.len();
    out.extend(&cube.faces);
    out.resize(out.len().next_multiple_of(4), 0);
    let edges_at = out.len();
    out.extend(cube.half.iter().flatten());
    for (k, offset) in [verts_at, planes_at, edges_at, faces_at]
        .into_iter()
        .enumerate()
    {
        put(
            &mut out,
            polytope_at + 8 * k,
            &(offset as u64).to_le_bytes(),
        );
    }
    for (k, value) in cube.centroid.into_iter().enumerate() {
        put(&mut out, polytope_at + 32 + 4 * k, &value.to_le_bytes());
    }
    for (k, count) in [8u32, 6, 24].into_iter().enumerate() {
        put(&mut out, polytope_at + 44 + 4 * k, &count.to_le_bytes());
    }
    for (k, word) in [0x1FDFu16, cube.material, cube.surface_flags]
        .into_iter()
        .enumerate()
    {
        put(&mut out, polytope_at + 76 + 2 * k, &word.to_le_bytes());
    }
    let mesh_at = out.len();
    out.resize(out.len() + 2 * 56, 0);
    let points_at = out.len();
    for point in vertices {
        out.extend(point.into_iter().chain([0.0]).flat_map(f32::to_le_bytes));
    }
    let tris_at = out.len();
    for (corners, mask, surface, material) in triangles {
        out.extend(corners.into_iter().flat_map(u32::to_le_bytes));
        out.extend([3i32, -1, -1].into_iter().flat_map(i32::to_le_bytes));
        out.extend(
            [material, surface, mask, 0]
                .into_iter()
                .flat_map(u16::to_le_bytes),
        );
    }
    let nodes_at = out.len();
    let bvh = bvh_nodes();
    for node in bvh {
        out.extend(node);
    }
    for (k, (tris, count, nodes, node_count)) in [
        (tris_at, 2u32, nodes_at, 3u32),
        (tris_at + 64, 1, nodes_at + 96, 1),
    ]
    .into_iter()
    .enumerate()
    {
        let base = mesh_at + 56 * k;
        put(&mut out, base, &(nodes as u64).to_le_bytes());
        put(&mut out, base + 8, &(points_at as u64).to_le_bytes());
        put(&mut out, base + 16, &(tris as u64).to_le_bytes());
        put(&mut out, base + 24, &node_count.to_le_bytes());
        put(&mut out, base + 28, &4u32.to_le_bytes());
        put(&mut out, base + 32, &count.to_le_bytes());
        put(&mut out, base + 36, &1u32.to_le_bytes());
        put(&mut out, base + 48, &bvh[3 * k][28..30]);
        out[base + 50] = k as u8;
    }
    for (k, (count, table)) in [
        (1u32, sphere_at),
        (1, capsule_at),
        (1, polytope_at),
        (2, mesh_at),
    ]
    .into_iter()
    .enumerate()
    {
        put(&mut out, 4 * k, &count.to_le_bytes());
        put(&mut out, 16 + 8 * k, &(table as u64).to_le_bytes());
    }
    out
}

/// One BVH node: bounds, first triangle or second-child offset, mask, split
/// axis, leaf count.
fn bvh_node(low: [f32; 3], high: [f32; 3], index: i32, mask: u16, axis: u8, count: u8) -> [u8; 32] {
    let mut node = [0; 32];
    for (k, value) in low.into_iter().chain(high).enumerate() {
        put(&mut node, 4 * k, &value.to_le_bytes());
    }
    put(&mut node, 24, &index.to_le_bytes());
    put(&mut node, 28, &mask.to_le_bytes());
    node[30] = axis;
    node[31] = count;
    node
}

/// The first mesh's root over its two triangles' leaves, then the second
/// mesh's single leaf.
fn bvh_nodes() -> [[u8; 32]; 4] {
    [
        bvh_node([0.0; 3], [5.0; 3], 2, 0x1FDF, 0, 0),
        bvh_node([0.0; 3], [1.0, 0.0, 1.0], 0, 0x1FDF, 0, 1),
        bvh_node([0.0; 3], [5.0; 3], 1, 0x04C0, 0, 1),
        bvh_node([0.0; 3], [5.0; 3], 0, 0x1B9F, 0, 1),
    ]
}

/// The header's source of a test cache (`{"map": "0x0"}`).
fn source() -> Source {
    Source {
        map: 0,
        chunk: 0,
        ckey: String::new(),
        props: 0,
        geometry: Geometry::Movement,
    }
}

/// A parsed mesh the way the server's reader returns it.
fn read_back(mesh: &Mesh) -> cache::Mesh {
    cache::Mesh {
        vertices: mesh.vertices.clone(),
        triangles: mesh
            .records
            .iter()
            .map(|&(corners, mask, surface, material)| cache::Triangle {
                corners: [corners[0], corners[1], corners[2]],
                wings: [corners[3], corners[4], corners[5]],
                mask,
                surface,
                material,
            })
            .collect(),
        nodes: mesh
            .nodes
            .chunks_exact(32)
            .map(|node| {
                let float =
                    |k: usize| f32::from_le_bytes(node[4 * k..4 * k + 4].try_into().unwrap());
                cache::BvhNode {
                    low: [float(0), float(1), float(2)],
                    high: [float(3), float(4), float(5)],
                    index: i32::from_le_bytes(node[24..28].try_into().unwrap()),
                    mask: u16::from_le_bytes([node[28], node[29]]),
                    axis: node[30],
                    count: node[31],
                }
            })
            .collect(),
        body: mesh.body,
    }
}

/// A parsed polytope the way the server's reader returns it.
fn hull_back(body: u16, hull: &Hull) -> cache::Hull {
    cache::Hull {
        body,
        mask: hull.mask,
        material: hull.material,
        surface_flags: hull.surface_flags,
        centroid: hull.centroid,
        vertices: hull.points.clone(),
        planes: hull.planes.clone(),
        faces: hull.faces.clone(),
        half_edges: hull
            .half
            .iter()
            .map(|&[twin, origin, face, next]| cache::HalfEdge {
                twin: twin as i8,
                origin,
                face,
                next,
            })
            .collect(),
    }
}

fn kind(geometry: &StaticGeometry) -> &'static str {
    match geometry {
        StaticGeometry::Hull(_) => "hull",
        StaticGeometry::Mesh(_) => "mesh",
        StaticGeometry::Round { .. } => "round",
    }
}

/// `tests/test_game_mover.py::ChunkTests::test_only_what_stops_the_mover_is_kept_and_survives_the_cache`
/// with the format-8 additions: the round tables, sensors (body 0x800),
/// both property words, and no BVH once triangles are filtered.
#[test]
fn only_what_stops_the_mover_is_kept_and_survives_the_cache() {
    let parsed = parse_chunk(&chunk(), CATEGORY).unwrap();
    let meshes = &parsed.meshes;
    // The 0x04C0 triangle stops only shots; vertex numbers are the kept ones,
    // wings too.
    assert_eq!(
        (&meshes[0].vertices, &meshes[0].records, meshes[0].body),
        (
            &vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [5.0; 3]],
            &vec![([0, 1, 2, 3, -1, -1], 0x1FDF, 0, 3)],
            1
        )
    );
    assert_eq!(
        (&meshes[1].records[..], meshes[1].body),
        (&[([0, 1, 2, 2, -1, -1], 0x1B9F, 1, 0x8005)][..], 0x800)
    );
    assert!(meshes.iter().all(|mesh| mesh.nodes.is_empty()));
    let (body, hull) = &parsed.hulls[0];
    assert_eq!(
        (
            parsed.hulls.len(),
            *body,
            hull.mask,
            hull.material,
            hull.points.len(),
            hull.half.len()
        ),
        (1, 1, 0x1FDF, 0x11, 8, 24)
    );
    let blob = pack("test", &parsed, &source(), &[], &[], &[]).unwrap();
    let cache = read_movement_cache(blob.as_slice()).unwrap();
    assert_eq!(
        cache.meshes,
        meshes.iter().map(read_back).collect::<Vec<_>>()
    );
    assert_eq!(
        cache.hulls,
        parsed
            .hulls
            .iter()
            .map(|(body, hull)| hull_back(*body, hull))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        cache.rounds,
        [
            cache::Shape::Sphere {
                body: 0x800,
                mask: 0x18,
                material: 7,
                surface_flags: 0x21,
                center: [20.0, 1.0, 0.0],
                radius: 0.5,
            },
            cache::Shape::Capsule {
                body: 1,
                mask: 0x1FDF,
                material: 9,
                surface_flags: 0x40,
                a: [30.0, 0.0, 0.0],
                b: [30.0, 2.0, 0.0],
                radius: 0.25,
            },
        ]
    );
    assert!(cache.models.is_empty() && cache.placements.is_empty());
    assert_eq!(
        (
            &cache.header.source["triangles"],
            cache.header.hulls,
            cache.header.spheres,
            cache.header.capsules
        ),
        (&serde_json::json!(2), 1, 1, 1)
    );
    let identifiers = BTreeSet::new();
    let scene = CollisionScene::movement_probe(&cache, &identifiers).unwrap();
    // The top of the polytope cube.
    let hit = scene
        .triangles()
        .ground(10.5, 0.5, 3.0, -1.0, CATEGORY)
        .unwrap();
    assert_eq!((hit.y, hit.normal), (1.0, [0.0, 1.0, 0.0]));
    let world = ContactWorld::from_movement_cache(cache, &identifiers).unwrap();
    let kinds: Vec<_> = world
        .shapes()
        .iter()
        .map(|shape| kind(shape.geometry()))
        .collect();
    // In AA51DA0's creation order: spheres, capsules, polytopes, meshes.
    assert_eq!(kinds, ["round", "round", "hull", "mesh", "mesh"]);
    assert_eq!(world.shapes()[2].surface_flags(), 0x24);
    // A prop's solid records retain both property words and the body
    // category through v8 and placement.
    let models = vec![vec![
        (1, Shape::Sphere(0x18, 3, 0xA501, [0.0, 1.0, 0.0], 0.5)),
        (
            0x80,
            Shape::Capsule(0x18, 4, 0xB602, [2.0, 0.0, 0.0], [2.0, 1.0, 0.0], 0.25),
        ),
        (
            0x1000,
            Shape::Hull(hull_box([4.0, 5.0], [0.0, 1.0], [0.0, 1.0])),
        ),
    ]];
    let placed = [(0, 0, [0.0; 3], [1.0; 3], [0.0, 0.0, 0.0, 1.0])];
    let empty = Chunk {
        meshes: Vec::new(),
        hulls: Vec::new(),
        rounds: Vec::new(),
    };
    let blob = pack("solids", &empty, &source(), &models, &placed, &[]).unwrap();
    let cache = read_movement_cache(blob.as_slice()).unwrap();
    let world = ContactWorld::from_movement_cache(cache, &identifiers).unwrap();
    assert_eq!(
        world
            .shapes()
            .iter()
            .map(|shape| (shape.properties(), shape.filter().body))
            .collect::<Vec<_>>(),
        [(0xA501_0003, 1), (0xB602_0004, 0x80), (0x0024_0011, 0x1000)],
    );
}

/// Beyond the Python port: the ray cache keeps the triangles the mover's
/// leaves out, says so in its header, and reads as ray geometry. A shot
/// (the profiles' map mask `1FDF`) meets the `0x04C0` triangle the movement
/// geometry lacks, before the `1FDF` floor behind it. Its meshes stay whole
/// with their native BVHs, whose leaves name triangles in record order.
#[test]
fn the_ray_cache_keeps_every_category() {
    let parsed = parse_chunk(&chunk(), ALL_CATEGORIES).unwrap();
    assert_eq!(
        parsed.meshes[0].records,
        [
            ([0, 1, 2, 3, -1, -1], 0x1FDF, 0, 3),
            ([0, 1, 3, 3, -1, -1], 0x04C0, 0, 4)
        ]
    );
    let bvh = bvh_nodes();
    assert_eq!(parsed.meshes[0].nodes, bvh[..3].concat());
    assert_eq!(parsed.meshes[1].nodes, bvh[3]);
    let map = PRACTICE_RANGE;
    let source = Source {
        map,
        chunk: chunk_guid(map, COLLISION),
        ckey: "ab".into(),
        props: 0,
        geometry: Geometry::Rays,
    };
    let blob = pack("test", &parsed, &source, &[], &[], &[]).unwrap();
    assert!(matches!(
        read_movement_cache(blob.as_slice()),
        Err(CacheError::RayUsedForMovement)
    ));
    let identity = RayCacheIdentity {
        map_guid: map,
        collision_ckey: "ab",
        placement_ckey: None,
        prop_records_sha256: None,
    };
    let cache = read_ray_cache(blob.as_slice(), identity).unwrap();
    assert_eq!(
        cache.meshes,
        parsed.meshes.iter().map(read_back).collect::<Vec<_>>()
    );
    assert_eq!(
        cache
            .meshes
            .iter()
            .map(|mesh| mesh.admission(0))
            .collect::<Vec<_>>(),
        [0x1FDF, 0x1B9F]
    );
    let scene = CollisionScene::expanded_rays(&cache, &BTreeSet::new(), identity).unwrap();
    // Toward (0.3, 0.1, 0.1) on the 0x04C0 triangle, along its normal; the
    // floor (y = 0) is 0.64 m along.
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let origin = [0.3, 0.1 + 0.5 * half, 0.1 - 0.5 * half];
    let direction = [0.0, -half, half];
    let micrometres = |distance: f64| (distance * 1e6).round() / 1e6;
    let hit = |category| {
        let hit = scene.cast_ray(origin, direction, 1.0, category).unwrap();
        micrometres(hit.unwrap().distance)
    };
    assert_eq!(hit(0x1FDF), 0.5);
    assert_eq!(hit(CATEGORY), micrometres(origin[1] / half));
}

/// The 12 triangles of an axis-aligned box, as a mesh from loose triangles:
/// shared corners merged, each edge's wing the third corner of the other
/// triangle on it (`soup_mesh(box(...))` in `ow174/game/collision.py`).
fn box_mesh(x: [f32; 2], y: [f32; 2], z: [f32; 2], mask: u16) -> Mesh {
    let vertices: Vec<[f32; 3]> = x
        .into_iter()
        .flat_map(|x| y.into_iter().flat_map(move |y| z.map(|z| [x, y, z])))
        .collect();
    let faces = [
        [0, 1, 3, 2],
        [4, 6, 7, 5],
        [0, 4, 5, 1],
        [2, 3, 7, 6],
        [0, 2, 6, 4],
        [1, 5, 7, 3],
    ];
    let corners: Vec<[i32; 3]> = faces
        .into_iter()
        .flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]])
        .collect();
    let edge = |u: i32, w: i32| (u.min(w), u.max(w));
    let mut edges: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (number, &[a, b, c]) in corners.iter().enumerate() {
        for (u, w) in [(a, b), (b, c), (c, a)] {
            edges.entry(edge(u, w)).or_default().push(number);
        }
    }
    let records = corners
        .iter()
        .enumerate()
        .map(|(number, &[a, b, c])| {
            let wings = [(a, b), (b, c), (c, a)].map(|(u, w)| {
                edges[&edge(u, w)]
                    .iter()
                    .find(|&&other| other != number)
                    .and_then(|&other| corners[other].into_iter().find(|&x| x != u && x != w))
                    .unwrap_or(-1)
            });
            ([a, b, c, wings[0], wings[1], wings[2]], mask, 0, 0)
        })
        .collect();
    Mesh {
        body: 1,
        vertices,
        records,
        nodes: Vec::new(),
    }
}

/// `tests/test_game_mover.py::ChunkTests::test_a_prop_that_needs_an_identifier_is_kept_only_in_the_modes_that_list_it`
#[test]
fn a_prop_that_needs_an_identifier_is_kept_only_in_the_modes_that_list_it() {
    let floor = box_mesh([-5.0, 5.0], [0.0, 1.0], [-5.0, 5.0], 0x1FDF);
    let crate_model = vec![(1, Shape::Hull(hull_box([0.0, 1.0], [1.0, 2.0], [0.0, 1.0])))];
    // Needs 0x1234.
    let placements: [Placed; 1] = [(0, 0x1234, [0.0; 3], [1.0; 3], [0.0, 0.0, 0.0, 1.0])];
    let chunk = Chunk {
        meshes: vec![floor],
        hulls: Vec::new(),
        rounds: Vec::new(),
    };
    let blob = pack(
        "test",
        &chunk,
        &source(),
        &[crate_model],
        &placements,
        &[0x1234],
    )
    .unwrap();
    assert_eq!(&blob[8..12], &VERSION.to_le_bytes());
    let load = |identifiers: &BTreeSet<u64>| {
        let cache = read_movement_cache(blob.as_slice()).unwrap();
        let scene = CollisionScene::movement_probe(&cache, identifiers).unwrap();
        let world = ContactWorld::from_movement_cache(cache, identifiers).unwrap();
        (scene, world)
    };
    let triangles = |scene: &CollisionScene| {
        scene
            .triangles()
            .nearby([-100.0; 3], [100.0; 3], u16::MAX)
            .len()
    };
    let (scene, world) = load(&BTreeSet::new());
    assert_eq!((triangles(&scene), world.shapes().len()), (12, 1));
    let (scene, world) = load(&BTreeSet::from([0x1234]));
    assert_eq!((triangles(&scene), world.shapes().len()), (24, 2));
    let top = scene.triangles().ground(0.5, 0.5, 3.0, 0.0, CATEGORY);
    assert_eq!(top.map(|hit| hit.y), Some(2.0));
    let prop = &world.shapes()[1];
    assert_eq!(
        (kind(prop.geometry()), prop.frame()),
        (
            "hull",
            Some(ContactFrame {
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
            })
        )
    );
    // A cache of pass 3 is not read; it has to be built again.
    let mut old = blob.clone();
    old[8..12].copy_from_slice(&3u32.to_le_bytes());
    assert!(matches!(
        read_movement_cache(old.as_slice()),
        Err(CacheError::Version(3))
    ));
}
