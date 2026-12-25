use super::super::placement::{PlacementCast, PlacementHit, PlacementOverlap};
use super::*;
use crate::{
    codecs::CodecTable,
    snapshot::{SnapshotEncoder, View},
};
use lucy_physics::mover::trial::PlacedCapsule;
use std::sync::Mutex;

const BODY: u32 = 0xa000_0101;
/// The owner's team's profile, which the graph keeps in a variable.
const PROFILE: u64 = 0x0690_0000_0000_0112;

/// A floor and a ceiling without end, and a push-out that answers `room`.
#[derive(Debug)]
struct Shaft {
    floor: f32,
    ceiling: f32,
    /// The small sphere of the first test hits something.
    filled: bool,
    room: Option<[f32; 3]>,
    casts: Mutex<usize>,
    asked: Mutex<Vec<([f32; 3], PlacedCapsule)>>,
}

impl Default for Shaft {
    fn default() -> Self {
        Self {
            floor: -100.0,
            ceiling: 100.0,
            filled: false,
            room: None,
            casts: Mutex::default(),
            asked: Mutex::default(),
        }
    }
}

impl World for Shaft {
    fn map_rays(&self) -> Option<&dyn MapRays> {
        Some(self)
    }

    fn make_room(
        &self,
        _: Site,
        place: [f32; 3],
        capsule: PlacedCapsule,
        profile: Option<u64>,
    ) -> Option<Option<[f32; 3]>> {
        assert_eq!(profile, Some(PROFILE));
        self.asked.lock().unwrap().push((place, capsule));
        Some(self.room)
    }
}

impl MapRays for Shaft {
    fn cast(
        &self,
        _: Option<u32>,
        _: [f64; 3],
        _: [f64; 3],
        _: f64,
        _: Option<u64>,
    ) -> Option<Option<MapHit>> {
        Some(None)
    }
    fn meets_bodies(&self, _: Option<u64>) -> bool {
        false
    }
    fn map_mask(&self, _: Option<u64>) -> u16 {
        u16::MAX
    }
    fn body_mask(&self, _: Option<u64>) -> u16 {
        u16::MAX
    }

    fn placement_cast(&self, query: &PlacementCast<'_>) -> Option<Option<PlacementHit>> {
        assert_eq!((query.profile, query.ignore), (Some(PROFILE), &[BODY][..]));
        *self.casts.lock().unwrap() += 1;
        let [x, from, z] = query.start;
        let to = query.end[1];
        let hit = |y: f32| (from.min(to)..=from.max(to)).contains(&y).then_some(y);
        Some(
            hit(self.ceiling)
                .or_else(|| hit(self.floor))
                .map(|y| PlacementHit {
                    point: [x, y, z],
                    normal: [0.0, 1.0, 0.0],
                    entity: 0,
                    surface: 0,
                    fraction: (from - y) / (from - to),
                    shape: 0,
                }),
        )
    }

    fn placement_overlap(&self, query: &PlacementOverlap<'_>) -> Option<Option<u32>> {
        let blocked = query.b[1] + query.radius > self.ceiling
            || query.a[1] - query.radius < self.floor
            || self.filled && query.a == query.b;
        Some(blocked.then_some(0))
    }
}

fn float(value: f64) -> Json {
    json!({"$":"STUConfigVarFloat", "m_value":value})
}

/// The Translocator's numbers: a capsule 2 m tall whose offset is minus
/// its width, here with a radius of 0.25 m.
fn searching(world: &mut Shaft, source: [f64; 3]) -> Component {
    let graphs = store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STU_C3CA88AA",
                Some(0),
                json!({
                    "m_69232622":var(5, false),
                    "m_21A537D3":float(2.0), "m_69DB3949":float(0.25),
                    "m_D30B4E6C":float(-0.5), "m_5154A0FD":float(0.1),
                    "m_castFilter":{"$":"STUConfigVarFilter", "m_C1903771":var(6, false)},
                    "m_0BFDFD06":{"$":"STUConfigVarBool", "m_value":1},
                    "m_CC27E08A":var(20, false), "m_264326B3":var(21, false),
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    )]);
    let mut root = Root::new(1, 42);
    root.variables.insert(5, Value::Vector(source));
    root.variables.insert(6, Value::Asset(PROFILE));
    Component::start(
        Arc::new(graphs),
        BODY,
        Variables::new(),
        vec![root],
        0,
        world,
        MAX_INIT_WORK,
    )
    .unwrap()
}

/// The place in hundredths of a millimetre, and whether it is one.
fn found(component: &Component) -> ([i64; 3], bool) {
    let snapshot = component.snapshot().unwrap();
    let value = |id| snapshot.resolved_bindings[&(1, id)].clone();
    let (Value::Vector(place), Value::Bool(found)) = (value(20), value(21)) else {
        panic!("a place and a flag");
    };
    (place.map(|lane| (lane * 1e5).round() as i64), found)
}

#[test]
fn a_free_place_is_as_high_over_the_source_as_the_capsule_allows() {
    // Nothing overhead: the ray's end less the gap is the capsule's top,
    // -0.5 + 2 m over the source, and the feet are the offset below it.
    let mut world = Shaft::default();
    let component = searching(&mut world, [3.0, 0.0, 4.0]);
    assert_eq!(found(&component), ([300_000, 100_000, 400_000], true));
    assert!(world.asked.lock().unwrap().is_empty());
}

#[test]
fn a_low_ceiling_pushes_the_capsule_out_and_the_place_is_tested_again() {
    let capsule = PlacedCapsule {
        foot: -0.25,
        length: 1.5,
        radius: 0.25,
    };
    // The push-out starts half a radius and a centimetre under the ceiling.
    let start = [3.0, 1.2 - 0.135, 4.0];
    for (room, floor, expected) in [
        // It fits: the capsule spans -0.9 to 1.1 m.
        (
            Some([3.0, -0.4, 4.0]),
            -1.0,
            ([300_000, -90_000, 400_000], true),
        ),
        // Moved onto the floor, it doesn't.
        (Some([3.0, -0.4, 4.0]), -0.8, ([300_000, 0, 400_000], false)),
        (None, -1.0, ([300_000, 0, 400_000], false)),
    ] {
        let mut world = Shaft {
            floor,
            ceiling: 1.2,
            room,
            ..Shaft::default()
        };
        let component = searching(&mut world, [3.0, 0.0, 4.0]);
        assert_eq!(found(&component), expected);
        let asked = world.asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, capsule);
        assert!((asked[0].0[1] - start[1]).abs() < 1e-6, "{asked:?}");
    }

    // Something else fills the start: no push-out.
    let mut world = Shaft {
        ceiling: 1.2,
        filled: true,
        room: Some([3.0, -0.4, 4.0]),
        ..Shaft::default()
    };
    let component = searching(&mut world, [3.0, 0.0, 4.0]);
    assert_eq!(found(&component), ([300_000, 0, 400_000], false));
    assert!(world.asked.lock().unwrap().is_empty());
}

#[test]
fn a_search_follows_its_source_and_keeps_the_last_free_place() {
    let mut world = Shaft::default();
    let mut component = searching(&mut world, [3.0, 0.0, 4.0]);
    let casts = |world: &Shaft| std::mem::take(&mut *world.casts.lock().unwrap());
    assert_eq!(casts(&world), 2);
    let step = |component: &mut Component, world: &mut Shaft, frame, x| {
        component
            .set_instance_variable(1, 5, Value::Vector([x, 0.0, 4.0]), world)
            .unwrap();
        component.advance_frame(frame, world).unwrap();
        (found(component), casts(world))
    };
    // Less than 0.1 m: it doesn't look.
    let first = ([300_000, 100_000, 400_000], true);
    assert_eq!(step(&mut component, &mut world, 1, 3.09), (first, 0));
    let second = ([320_000, 100_000, 400_000], true);
    assert_eq!(step(&mut component, &mut world, 2, 3.2), (second, 2));
    // Under a low ceiling: no place, so the last one stays, and the flag.
    world.ceiling = 1.2;
    assert_eq!(step(&mut component, &mut world, 3, 5.0), (second, 1));
}

/// The body stands on (1, 2, 3).
struct Standing;

impl World for Standing {
    fn entity_position(&self, _: Site, entity: u32) -> Option<[f64; 3]> {
        (entity == BODY).then_some([1.0, 2.0, 3.0])
    }
}

fn teleporting(destination: Json) -> (Component, GraphStore) {
    let mut fixture = graph(
        0x0c19,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(
                1,
                "STU_746F8777",
                Some(0),
                json!({
                    "m_AF774F7D":destination, "m_E3779CD0":float(90.0),
                    "m_2B98273A":float(0.2),
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    );
    fixture["remote"] = json!([1]);
    let component = Component::start(
        Arc::new(store(vec![fixture.clone()])),
        BODY,
        Variables::new(),
        vec![Root::new(1, 0x0c19)],
        0,
        &mut Standing,
        MAX_INIT_WORK,
    )
    .unwrap();
    (component, store(vec![fixture]))
}

#[test]
fn a_teleport_moves_at_once_and_lasts_for_its_seconds() {
    let place = |x: f64| json!({"$":"STUConfigVarVec3", "m_value":{"X":x,"Y":1.0,"Z":4.0}});
    let (mut component, graphs) = teleporting(place(3.0));
    assert_eq!(
        component.take_motions(),
        [Motion::Teleport {
            position: [3.0, 1.0, 4.0],
            yaw: Some(16_384),
        }]
    );
    let codecs = CodecTable::client();
    let owner = SnapshotEncoder::new(&graphs, &codecs)
        .project(component.snapshot().unwrap(), View::Owner)
        .unwrap();
    assert_eq!(
        owner.state_payload(1, 0),
        Some(&BTreeMap::from([
            ("end".into(), Value::Integer(200)),
            ("first".into(), Value::Vector([3.0, 1.0, 4.0])),
            ("second".into(), Value::Vector([1.0, 2.0, 3.0])),
        ]))
    );
    let active =
        |component: &Component| component.snapshot().unwrap().instances[&1].states[&0].active;
    // 0.2 s end in the frame from 192 to 208 ms.
    for frame in 1..=11 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
        assert!(active(&component), "{frame}");
    }
    for frame in 12..=13 {
        component.advance_frame(frame, &mut EmptyWorld).unwrap();
    }
    assert!(!active(&component));
    assert!(component.take_motions().is_empty());

    // 100 km away is nowhere: the state ends without a move.
    let (mut component, _) = teleporting(place(1e5));
    assert!(component.take_motions().is_empty());
    assert!(!active(&component));
}
