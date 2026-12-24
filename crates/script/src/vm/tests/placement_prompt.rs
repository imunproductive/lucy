use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

use super::super::{
    placement::{PlacementCast, PlacementHit},
    placement_prompt::{PlacementPromptAttachment, PlacementPromptCast, PlacementPromptFrame},
};
use super::*;
use lucy_physics::{
    collision::cache::{Mesh, Triangle},
    contact::{
        mesh::ContactMesh,
        world::{ContactWorld, StaticGeometry, StaticShape},
    },
};

/// VM service fixture backed by the production native contact queries. The
/// test universe has a finite floor, no damage areas and identity attachment.
struct Scene {
    contacts: ContactWorld,
    queries: AtomicUsize,
    query_masks: Mutex<Vec<(u16, u16, u64, bool)>>,
    body_mask: u16,
    absent: bool,
    eye: [f32; 3],
    attachment: Option<PlacementPromptAttachment>,
}

impl std::fmt::Debug for Scene {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scene")
            .field("absent", &self.absent)
            .finish_non_exhaustive()
    }
}

impl Scene {
    fn new(surface: u16) -> Self {
        let mesh = ContactMesh::new(
            Mesh {
                vertices: vec![[-50.0, 0.0, -50.0], [0.0, 0.0, 50.0], [50.0, 0.0, -50.0]],
                triangles: vec![Triangle {
                    corners: [0, 1, 2],
                    wings: [-1; 3],
                    mask: 0x18,
                    surface,
                    material: 0,
                }],
                nodes: Vec::new(),
                body: 1,
            },
            [1.0; 3],
            0x18,
        )
        .unwrap();
        Self {
            contacts: ContactWorld::new(vec![
                StaticShape::new(StaticGeometry::Mesh(Arc::new(mesh)), None, 0).unwrap(),
            ])
            .unwrap(),
            queries: AtomicUsize::new(0),
            query_masks: Mutex::new(Vec::new()),
            body_mask: 0x1081,
            absent: false,
            eye: [0.0, 1.5, 0.0],
            attachment: None,
        }
    }

    fn query(&self, query: &PlacementCast<'_>, segment: [f32; 3]) -> Option<Option<PlacementHit>> {
        self.queries.fetch_add(1, Ordering::Relaxed);
        if self.absent {
            return Some(None);
        }
        Some(
            self.contacts
                .placement_segment_sweep(query.start, query.end, segment, query.radius, |_| 0x18)
                .ok()?
                .map(|found| PlacementHit {
                    point: found.hit.point,
                    normal: found.hit.normal,
                    entity: 0,
                    surface: found.surface,
                    fraction: found.hit.fraction,
                    shape: found.shape,
                }),
        )
    }
}

impl World for Scene {
    fn map_rays(&self) -> Option<&dyn MapRays> {
        Some(self)
    }
    fn placement_prompt_frame(&self, _: Site, _: u32) -> Option<PlacementPromptFrame> {
        Some(PlacementPromptFrame {
            eye: self.eye,
            aim: [0.0, -1.0, 0.0],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            map_mask: 0x18,
            body_mask: self.body_mask,
        })
    }
    fn placement_prompt_region(
        &self,
        _: Site,
        _: [f32; 3],
        _: [f32; 3],
    ) -> Option<Option<[f32; 3]>> {
        Some(None)
    }
    fn placement_prompt_ground(
        &self,
        _: Site,
        hit: &PlacementHit,
        radius: f32,
        allow: bool,
        _: u16,
    ) -> Option<bool> {
        self.contacts.placement_ground(
            hit.shape,
            hit.point,
            hit.normal,
            hit.surface,
            radius,
            allow,
            0x18,
        )
    }
    fn placement_prompt_attachment(
        &self,
        _: Site,
        hit: &PlacementHit,
    ) -> Option<PlacementPromptAttachment> {
        Some(self.attachment.unwrap_or(PlacementPromptAttachment {
            point: hit.point,
            entity: 0,
            attachment: 0,
        }))
    }
}

impl MapRays for Scene {
    fn cast(
        &self,
        _: Option<u32>,
        _: [f64; 3],
        _: [f64; 3],
        _: f64,
        _: Option<u64>,
    ) -> Option<Option<MapHit>> {
        None
    }
    fn meets_bodies(&self, _: Option<u64>) -> bool {
        false
    }
    fn map_mask(&self, _: Option<u64>) -> u16 {
        0x18
    }
    fn body_mask(&self, _: Option<u64>) -> u16 {
        u16::MAX
    }
    fn placement_cast(&self, query: &PlacementCast<'_>) -> Option<Option<PlacementHit>> {
        self.query(query, [0.0; 3])
    }
    fn placement_prompt_cast(
        &self,
        query: &PlacementPromptCast<'_>,
    ) -> Option<Option<PlacementHit>> {
        self.query_masks.lock().unwrap().push((
            query.map_mask,
            query.body_mask,
            query.deny,
            query.hit_shapes,
        ));
        self.query(&query.cast, query.segment)
    }
}

fn number(value: f32) -> Json {
    json!({"$":"STUConfigVarFloat", "m_value":value})
}

fn component(world: &mut Scene) -> Component {
    component_with(world, Json::Null)
}

fn component_with(world: &mut Scene, overrides: Json) -> Component {
    let message = |position, input| {
        node(
            position,
            "STUStatescriptEntryGameMessage",
            None,
            json!({
                "m_gameMessage":{"m_gameMessage":format!("0x024000000000{position:04X}")},
                "m_outPlug":plug(&[(1,input)], &[]),
            }),
        )
    };
    let mut selector = node(
        1,
        "STU_4C96470A",
        Some(0),
        json!({
            "m_DC05B2EE":{"$":"STU_B5A0CAF0"},
            "m_6386E7B4":number(35.0), "m_B3094B0E":number(0.5),
            "m_B42B2BEB":number(3.0), "m_15F880A4":number(0.75),
            "m_2ADABA5F":number(0.1745328), "m_3656A811":number(0.1),
            "m_33C8E790":number(0.8), "m_60B6AF94":number(1.5),
            "m_3E0AE839":var(20, false), "m_E21062B4":var(21, false),
            "m_2339572B":var(22, false), "m_30710B76":var(23, false),
            "m_C3240FFC":var(24, false), "m_1549F0F9":var(25, false),
            "m_2FECD1E3":var(26, false), "m_FF5DEB8F":var(27, false),
            "m_F6955E81":plug(&[(5,"m_inPlug")], &[]),
            "m_425337C6":plug(&[(6,"m_inPlug")], &[]),
        }),
    );
    selector["remote"] = json!(0);
    if let Some(fields) = overrides.as_object() {
        selector["fields"]
            .as_object_mut()
            .unwrap()
            .extend(fields.clone());
    }
    let mut fixture = graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            selector,
            message(2, "m_6647ED22"),
            message(3, ABORT_PLUG),
            message(4, "m_beginPlug"),
            node(
                5,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(28, false), "m_value":1}),
            ),
            node(
                6,
                "STUStatescriptActionSetVar",
                None,
                json!({"m_out_Var":var(28, false), "m_value":2}),
            ),
        ],
        json!([1]),
        json!([0, 2, 3, 4]),
    );
    fixture["remote"] = json!([1]);
    let graphs = store(vec![fixture]);
    let mut root = Root::new(1, 42);
    root.variables.insert(20, Value::Vector([99.0; 3]));
    root.variables.insert(27, Value::Integer(123));
    root.variables.insert(120, Value::Bool(false));
    Component::start(
        Arc::new(graphs),
        SEARCHER,
        Variables::new(),
        vec![root],
        0,
        world,
        MAX_INIT_WORK,
    )
    .unwrap()
}

fn value(component: &Component, id: u32) -> Value {
    component.snapshot().unwrap().instances[&1]
        .variables
        .get(&id)
        .cloned()
        .unwrap_or(Value::Null)
}

fn message(component: &mut Component, world: &mut Scene, id: u64) {
    component
        .queue_message(1, 0x0240_0000_0000_0000 | id, Variables::new())
        .unwrap();
    component.run_now(world).unwrap();
}

#[test]
fn confirmation_searches_once_without_duplicating_the_clients_preview_bindings() {
    let mut world = Scene::new(0);
    let mut component = component(&mut world);
    assert_eq!(world.queries.load(Ordering::Relaxed), 0);
    assert_eq!(value(&component, 20), Value::Vector([99.0; 3]));
    assert_eq!(value(&component, 21), Value::Null);
    assert_eq!(value(&component, 23), Value::Null);
    // Base596 binds none of the client's three preview outputs, nor the
    // four assignments. FF5DEB8F is unused by both native bodies.
    assert!((20..=27).all(|id| {
        !component
            .snapshot()
            .unwrap()
            .bindings
            .contains_key(&(1, id))
    }));
    message(&mut component, &mut world, 2);
    let destination = value(&component, 23);
    assert!(matches!(destination, Value::Vector(_)));
    assert_eq!(value(&component, 24), Value::Bool(true));
    assert_eq!(value(&component, 25), Value::Entity(0));
    assert_eq!(value(&component, 26), Value::Asset(0));
    assert_eq!(value(&component, 27), Value::Integer(123));
    assert_eq!(value(&component, 28), Value::Integer(1));
    let queries = world.queries.load(Ordering::Relaxed);
    assert!(queries > 0);
    world.absent = true;
    component.advance_frame(1, &mut world).unwrap();
    message(&mut component, &mut world, 2);
    assert_eq!(world.queries.load(Ordering::Relaxed), queries);
    assert_eq!(value(&component, 23), destination);
    assert_eq!(value(&component, 20), Value::Vector([99.0; 3]));
    assert_eq!(value(&component, 21), Value::Null);
    assert_eq!(value(&component, 28), Value::Integer(1));
    let state = &component.snapshot().unwrap().instances[&1].states[&0];
    assert!(state.active);
    assert_eq!(state.activation, 1);
    assert!(matches!(
        state.kind,
        StateKind::PlacementPrompt { frozen: 1 }
    ));
}

#[test]
fn confirmation_queries_current_geometry_and_only_reentry_releases_the_freeze() {
    let mut world = Scene::new(0);
    let mut component = component(&mut world);
    assert_eq!(world.queries.load(Ordering::Relaxed), 0);
    world.absent = true;
    message(&mut component, &mut world, 2);
    assert_eq!(value(&component, 24), Value::Bool(false));
    assert_eq!(value(&component, 23), Value::Null);
    assert_eq!(value(&component, 28), Value::Integer(2));
    let queries = world.queries.load(Ordering::Relaxed);
    world.absent = false;
    message(&mut component, &mut world, 2);
    assert_eq!(world.queries.load(Ordering::Relaxed), queries);
    assert_eq!(value(&component, 28), Value::Integer(2));
    message(&mut component, &mut world, 3);
    assert!((20..=27).all(|id| {
        !component
            .snapshot()
            .unwrap()
            .bindings
            .contains_key(&(1, id))
    }));
    assert_eq!(value(&component, 20), Value::Vector([99.0; 3]));
    message(&mut component, &mut world, 4);
    assert!(matches!(
        component.snapshot().unwrap().instances[&1].states[&0].kind,
        StateKind::PlacementPrompt { frozen: 0 }
    ));
    assert_eq!(world.queries.load(Ordering::Relaxed), queries);
    message(&mut component, &mut world, 2);
    assert_eq!(value(&component, 28), Value::Integer(1));
}

#[test]
fn confirmed_attachment_coordinates_are_not_replaced_with_preview_world_coordinates() {
    let mut world = Scene::new(0);
    world.attachment = Some(PlacementPromptAttachment {
        point: [2.0, 3.0, 4.0],
        entity: ALLY,
        attachment: 0x0110_0000_1234_5678,
    });
    let mut component = component(&mut world);
    message(&mut component, &mut world, 2);
    assert_eq!(value(&component, 23), Value::Vector([2.0, 3.0, 4.0]));
    assert_eq!(value(&component, 25), Value::Entity(ALLY));
    assert_eq!(value(&component, 26), Value::Asset(0x0110_0000_1234_5678));
}

#[test]
fn no_ground_surface_rejects_without_inventing_a_floor() {
    let mut world = Scene::new(1);
    let mut component = component(&mut world);
    assert_eq!(value(&component, 21), Value::Null);
    message(&mut component, &mut world, 2);
    assert_eq!(value(&component, 28), Value::Integer(2));
}

#[test]
fn owner_and_observer_strict_and_tolerant_codecs_project_the_actual_freeze_byte() {
    use crate::{
        codecs::{CodecTable, PayloadMode, StatePayload},
        snapshot::{SnapshotEncoder, View},
    };
    let mut world = Scene::new(0);
    let mut component = component(&mut world);
    let graphs = Arc::clone(&component.graphs);
    let codecs = CodecTable::client();
    for expected in [0, 1] {
        if expected == 1 {
            message(&mut component, &mut world, 2);
        }
        for policy in [Unknowns::Refuse, Unknowns::Tolerate] {
            for view in [View::Owner, View::Observer] {
                let projected = SnapshotEncoder::new(&graphs, &codecs)
                    .with_unknowns(policy)
                    .project(component.snapshot().unwrap(), view)
                    .unwrap();
                let payload = projected.state_payload(1, 0).unwrap();
                assert_eq!(
                    payload,
                    &StatePayload::from([("value".into(), Value::Integer(expected))])
                );
                for full in [false, true] {
                    let mode = if view == View::Owner {
                        PayloadMode::Owner {
                            full,
                            frame_time: 0,
                            frame_ms: 16,
                        }
                    } else {
                        PayloadMode::Remote { full }
                    };
                    let bits = codecs
                        .codec("STU_4C96470A")
                        .unwrap()
                        .payload(payload, mode)
                        .unwrap();
                    assert_eq!(bits.bit_len(), 8);
                    assert_eq!(bits.as_bytes(), &[expected as u8]);
                }
            }
        }
    }
}

#[test]
fn all_five_authored_search_shapes_can_confirm_real_ground() {
    // 00F2,0622,156B,1571,1902: the authored widths of the three plane
    // selectors are explicitly ZERO, not the native unset default 1.75.
    for (step, height, slope, radius, width, clearance, allow, minimum) in [
        (0.5, 0.75, 0.17453277, 0.1, 0.8, 1.5, false, 0.0),
        (0.4, 0.1, 0.1745328, 0.0, 0.0, 0.0, true, 0.0),
        (0.4, 1.0, 0.611, 0.0, 0.0, 0.0, false, 0.0),
        (0.5, 0.75, 0.1745328, 0.1, 1.05, 1.5, false, 1.0),
        (0.4, 0.1, 0.611, 0.0, 0.0, 0.0, true, 0.0),
    ] {
        let mut world = Scene::new(0);
        let mut component = component_with(
            &mut world,
            json!({
                "m_B3094B0E":number(step), "m_15F880A4":number(height),
                "m_2ADABA5F":number(slope), "m_3656A811":number(radius),
                "m_33C8E790":number(width), "m_60B6AF94":number(clearance),
                "m_E1B36EA9":{"$":"STUConfigVarBool","m_value":allow},
                "m_00A23E4B":number(minimum),
                "m_1B05EA98":number(if minimum > 0.0 { 3.0 } else { 1.0 }),
            }),
        );
        assert_eq!(value(&component, 21), Value::Null);
        message(&mut component, &mut world, 2);
        assert_eq!(value(&component, 28), Value::Integer(1));
    }
}

#[test]
fn candidate_condition_reads_scoped_instance_120_and_does_not_publish_it() {
    let mut world = Scene::new(0);
    // Off the origin: the point itself is the condition, and (0, 0, 0) is false.
    world.eye[0] = 1.0;
    let mut component = component_with(&mut world, json!({"m_73D52CDF":var(120, false)}));
    assert_eq!(value(&component, 21), Value::Null);
    assert_eq!(value(&component, 120), Value::Bool(false));
    message(&mut component, &mut world, 2);
    assert_eq!(value(&component, 28), Value::Integer(1));
    assert_eq!(value(&component, 120), Value::Bool(false));
}

#[test]
fn aliased_preview_and_destination_keep_authoritative_attachment_coordinates() {
    // 0622/156B/1902 bind both position descriptors to #2478. BC6BA0's
    // authoritative assignment is entity-local, even though the owner's
    // winning client selector previews the same variable in world space.
    let mut world = Scene::new(0);
    world.attachment = Some(PlacementPromptAttachment {
        point: [2.0, 3.0, 4.0],
        entity: ALLY,
        attachment: 0x0110_0000_1234_5678,
    });
    let mut component = component_with(&mut world, json!({"m_30710B76":var(20, false)}));
    message(&mut component, &mut world, 2);
    assert_eq!(value(&component, 20), Value::Vector([2.0, 3.0, 4.0]));
    assert_eq!(value(&component, 25), Value::Entity(ALLY));
    message(&mut component, &mut world, 3);
    assert_eq!(value(&component, 20), Value::Vector([2.0, 3.0, 4.0]));
}

#[test]
fn rejection_after_reentry_preserves_the_previous_confirmed_position_and_attachment() {
    for alias in [false, true] {
        let mut world = Scene::new(0);
        world.attachment = Some(PlacementPromptAttachment {
            point: [2.0, 3.0, 4.0],
            entity: ALLY,
            attachment: 0x0110_0000_1234_5678,
        });
        let destination = if alias { 20 } else { 23 };
        let mut component =
            component_with(&mut world, json!({"m_30710B76":var(destination, false)}));
        message(&mut component, &mut world, 2);
        message(&mut component, &mut world, 3);
        message(&mut component, &mut world, 4);
        world.absent = true;
        message(&mut component, &mut world, 2);
        assert_eq!(value(&component, 28), Value::Integer(2));
        assert_eq!(value(&component, 24), Value::Bool(false));
        assert_eq!(
            value(&component, destination),
            Value::Vector([2.0, 3.0, 4.0])
        );
        assert_eq!(value(&component, 25), Value::Entity(ALLY));
        assert_eq!(value(&component, 26), Value::Asset(0x0110_0000_1234_5678));
    }
}

#[test]
fn team_e_ground_masks_and_alternate_denials_do_not_leak_into_the_other_cast_phases() {
    for alternate in [false, true] {
        let mut world = Scene::new(0);
        world.body_mask = 0x1099;
        let mut component = component_with(
            &mut world,
            json!({
                "m_E7CB0C22":{"$":"STUConfigVarBool", "m_value":alternate},
            }),
        );
        message(&mut component, &mut world, 2);
        assert_eq!(value(&component, 28), Value::Integer(1));
        let masks = world.query_masks.lock().unwrap();
        let ordinary = if alternate { 0x1001 } else { 0x1081 };
        let ground = if alternate { 0x1019 } else { 0x1099 };
        let deny = if alternate { 0x85 } else { 5 };
        assert_eq!(masks.first(), Some(&(24, ordinary, deny, false)));
        assert!(masks.contains(&(24, ground, deny, false)));
        assert!(masks.iter().all(|&(map, body, flags, hit_shapes)| map == 24
            && (body == ordinary || (body == ground && !hit_shapes))
            && flags == deny));
        // BADA00's three sight casts and BAE210's final sweep use E001;
        // B9EB30 targeting and each BB0E50 ground query retain E000.
        let grounds = masks
            .iter()
            .filter(|&&(_, body, _, kind)| body == ground && !kind)
            .count();
        let clearance = masks.iter().filter(|&&(_, _, _, kind)| kind).count();
        assert_eq!(clearance, 4 * grounds);
    }
}
