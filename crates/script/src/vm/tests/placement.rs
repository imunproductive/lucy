use super::super::placement::{PlacementCast, PlacementHit, PlacementOverlap, PlacementResult};
use super::*;

#[derive(Debug, Default)]
struct Floor {
    absent: bool,
    blocked: bool,
    no_placement: bool,
}

impl World for Floor {
    fn map_rays(&self) -> Option<&dyn MapRays> {
        Some(self)
    }
}

impl MapRays for Floor {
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
        if self.absent || query.start[1] < 0.0 || query.end[1] > 0.0 {
            return Some(None);
        }
        let fraction = query.start[1] / (query.start[1] - query.end[1]);
        Some(Some(PlacementHit {
            point: std::array::from_fn(|axis| {
                query.start[axis] + fraction * (query.end[axis] - query.start[axis])
            }),
            normal: [0.0, 1.0, 0.0],
            entity: 0,
            surface: if self.no_placement { 0x10000 } else { 0 },
            fraction,
            shape: 0,
        }))
    }

    fn placement_overlap(&self, query: &PlacementOverlap<'_>) -> Option<Option<u32>> {
        // The selector, not a mover default, supplies this capsule.
        assert_eq!(query.radius, 0.3);
        assert!(query.a[1] > query.radius);
        assert!(query.b[1] >= query.a[1]);
        Some(self.blocked.then_some(0))
    }
}

fn vector(value: [f64; 3]) -> Json {
    json!({"$":"STUConfigVarVec3", "m_value":{"X":value[0],"Y":value[1],"Z":value[2]}})
}

fn selector(secondary: bool) -> Json {
    let ray = |x| {
        json!({"$":"STU_70C754CD",
        "m_11EFE48E":vector([x, 1.0, 4.0]),
        "m_35961153":vector([0.0, -1.0, 0.0]),
        "m_CDEB2148":vector([0.0, 0.0, 1.0]),
        "m_castLength":{"$":"STUConfigVarFloat", "m_value":2.0}})
    };
    let mut fields = json!({
        "m_75198C98":ray(3.0), "m_7BA28FCB":vector([0.0, 0.0, 1.0]),
        "m_6E501A38":vector([0.0, 1.0, 0.0]),
        "m_BA42208A":{"$":"STUConfigVarFloat", "m_value":0.9},
        "m_5EF7CDF0":{"$":"STUConfigVarFloat", "m_value":45.0},
        "m_EDAC6F89":{"$":"STUConfigVarFloat", "m_value":45.0},
        "m_379A1F36":{"$":"STUConfigVarFloat", "m_value":0.1},
        "m_DD8CAB8A":{"$":"STUConfigVarFloat", "m_value":0.1},
        "m_5EE0FF8C":{"$":"STUConfigVarFloat", "m_value":0.25},
        "m_D72E09E7":{"$":"STUConfigVarFloat", "m_value":0.3},
        "m_C72356CD":{"$":"STUConfigVarFloat", "m_value":0.7},
        "m_E94E5E01":var(20, false), "m_1EB0DDDA":var(21, false),
        "m_9AC8B314":var(22, false), "m_40191117":var(23, false),
        "m_A7A6FBE7":var(24, false), "m_B747F285":var(25, false),
        "m_68FB80DA":var(26, false),
        "m_2D3A077F":var(27, false), "m_3D226439":var(28, false),
        "m_F6955E81":plug(&[(5, "m_inPlug")], &[]),
        "m_425337C6":plug(&[(6, "m_inPlug")], &[]),
    });
    if secondary {
        fields["m_D14637AE"] = ray(7.0);
    }
    fields
}

fn component(world: &mut Floor, secondary: bool) -> Component {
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
    // How often the confirmation followed a plug.
    let count = |position, id| {
        node(
            position,
            "STUStatescriptActionSetVar",
            None,
            json!({
                "m_out_Var":var(id, false),
                "m_value":{"$":"STU_919FD47C","m_expression":{
                    "$":"STUConfigVarExpressionData","m_opcodes":[8,0,6,0,23,0],
                    "m_dynamicVars":[var(id, false)],"m_D99EF254":[1.0]}},
            }),
        )
    };
    let graphs = store(vec![graph(
        42,
        vec![
            entry(&[(1, "m_beginPlug")]),
            node(1, "STU_43DB06B1", Some(0), selector(secondary)),
            message(2, "m_6647ED22"),
            message(3, ABORT_PLUG),
            message(4, "m_beginPlug"),
            count(5, 30),
            count(6, 31),
        ],
        json!([1]),
        json!([0, 2, 3, 4]),
    )]);
    let mut root = Root::new(1, 42);
    root.variables.insert(20, Value::Vector([99.0; 3]));
    root.variables.insert(30, Value::Float(0.0));
    root.variables.insert(31, Value::Float(0.0));
    Component::start(
        Arc::new(graphs),
        42,
        Variables::new(),
        vec![root],
        0,
        world,
        MAX_INIT_WORK,
    )
    .unwrap()
}

fn values(component: &Component) -> [Value; 7] {
    let snapshot = component.snapshot().unwrap();
    std::array::from_fn(|slot| {
        let id = 20 + slot as u32;
        snapshot
            .resolved_bindings
            .get(&(1, id))
            .or_else(|| snapshot.instances[&1].variables.get(&id))
            .cloned()
            .unwrap_or(Value::Null)
    })
}

fn message(component: &mut Component, world: &mut Floor, message: u64) {
    component
        .queue_message(1, 0x0240_0000_0000_0000 | message, Variables::new())
        .unwrap();
    component.run_now(world).unwrap();
}

#[test]
fn selector_outputs_keep_geometry_but_distinguish_a_miss_from_a_blocked_placement() {
    let mut world = Floor::default();
    let mut component = component(&mut world, false);
    let values0 = values(&component);
    assert_eq!(values0[0], Value::Vector([3.0, 0.0, 4.0]));
    assert_eq!(values0[1..3], [Value::Bool(true), Value::Bool(true)]);
    assert_eq!(values0[5], Value::Vector([3.0, 0.0, 4.0]));
    assert_eq!(values0[6], Value::Entity(0));
    // Native rsqrtps estimates differ by CPU. Derive the exact f32
    // Newton result from this machine's instruction, not an Intel seed
    // literal: the current CPU's 0x3f7ff800 refines to exactly 1.0.
    let seed = lucy_simd::reciprocal_sqrt_estimate(1.0);
    let one = f64::from((3.0_f32 - seed * seed) * (seed * 0.5));
    assert_eq!(values0[3], Value::Vector([0.0, one, 0.0]));
    assert_eq!(values0[4], Value::Vector([0.0, 0.0, one]));

    world.blocked = true;
    component.advance_frame(1, &mut world).unwrap();
    assert_eq!(values(&component)[0], values0[0]);
    assert_eq!(
        values(&component)[1..3],
        [Value::Bool(false), Value::Bool(true)]
    );

    world.absent = true;
    component.advance_frame(2, &mut world).unwrap();
    assert_eq!(
        values(&component),
        [
            values0[0].clone(),
            Value::Bool(false),
            Value::Bool(false),
            Value::Vector([0.0; 3]),
            Value::Vector([0.0; 3]),
            Value::Vector([0.0; 3]),
            Value::Entity(0),
        ]
    );
}

#[test]
fn a_confirmation_writes_the_spot_searched_not_the_drawn_preview() {
    for blocked in [false, true] {
        let mut world = Floor {
            blocked,
            ..Floor::default()
        };
        let mut component = component(&mut world, true);
        // The preview shows the second ray's floor, x = 7.
        assert_eq!(values(&component)[0], Value::Vector([7.0, 0.0, 4.0]));
        message(&mut component, &mut world, 2);
        let variables = &component.snapshot().unwrap().instances[&1].variables;
        let confirmed = [27, 28].map(|id| variables.get(&id).cloned());
        if blocked {
            assert_eq!(confirmed, [None, None], "a rejection writes nothing");
        } else {
            assert_eq!(
                confirmed,
                [Some(Value::Vector([3.0, 0.0, 4.0])), Some(Value::Entity(0))]
            );
        }
    }
}

#[test]
fn a_confirmation_follows_success_or_rejection_once_per_begin() {
    // Every hit has room or not: the retained result picks the plug.
    for (blocked, expected) in [(false, [1.0, 0.0]), (true, [0.0, 1.0])] {
        let mut world = Floor {
            blocked,
            ..Floor::default()
        };
        let mut component = component(&mut world, false);
        let counts = |component: &Component| {
            let snapshot = component.snapshot().unwrap();
            [30, 31].map(|id| snapshot.instances[&1].variables[&id].clone())
        };
        assert_eq!(counts(&component), [0.0; 2].map(Value::Float));
        // The byte's edge fires it; the world changing after doesn't.
        message(&mut component, &mut world, 2);
        world.blocked = !blocked;
        message(&mut component, &mut world, 2);
        assert_eq!(counts(&component), expected.map(Value::Float));
        // Ended, it takes no confirmation; begun again it takes one more.
        world.blocked = blocked;
        message(&mut component, &mut world, 3);
        message(&mut component, &mut world, 2);
        assert_eq!(counts(&component), expected.map(Value::Float));
        message(&mut component, &mut world, 4);
        message(&mut component, &mut world, 2);
        assert_eq!(
            counts(&component),
            expected.map(|count| Value::Float(2.0 * count))
        );
    }
}

#[test]
fn freeze_is_a_property_byte_not_an_end_and_rebegin_releases_the_old_result() {
    let mut world = Floor::default();
    let mut component = component(&mut world, false);
    let before = values(&component);
    message(&mut component, &mut world, 2);
    world.absent = true;
    component.advance_frame(1, &mut world).unwrap();
    assert_eq!(values(&component), before);
    assert!(matches!(
        component.snapshot().unwrap().instances[&1].states[&0].kind,
        StateKind::Placement { frozen: 1, .. }
    ));
    message(&mut component, &mut world, 3);
    let snapshot = component.snapshot().unwrap();
    assert!((20..=26).all(|id| !snapshot.bindings.contains_key(&(1, id))));
    assert_eq!(
        snapshot.instances[&1].variables[&20],
        Value::Vector([99.0; 3])
    );
    message(&mut component, &mut world, 4);
    assert_eq!(values(&component)[0], Value::Vector([0.0; 3]));
    assert!(matches!(
        component.snapshot().unwrap().instances[&1].states[&0].kind,
        StateKind::Placement { frozen: 0, .. }
    ));
}

#[test]
fn secondary_ray_overwrites_geometry_without_changing_primary_validity() {
    let mut world = Floor {
        blocked: true,
        ..Floor::default()
    };
    let component = component(&mut world, true);
    let values = values(&component);
    assert_eq!(values[0], Value::Vector([7.0, 0.0, 4.0]));
    assert_eq!(values[1..3], [Value::Bool(false), Value::Bool(true)]);
    assert_eq!(values[5], Value::Vector([7.0, 0.0, 4.0]));
}

#[test]
fn native_surface_no_placement_bit_rejects_the_support_but_keeps_the_hit() {
    let mut world = Floor {
        no_placement: true,
        ..Floor::default()
    };
    let component = component(&mut world, false);
    assert_eq!(
        values(&component)[1..3],
        [Value::Bool(false), Value::Bool(true)]
    );
}

#[test]
fn retained_block_outputs_use_all_seven_native_slots_and_hit_gates_only_three_vectors() {
    let result = PlacementResult {
        point: [1.0_f32.to_bits(), 2.0_f32.to_bits(), 3.0_f32.to_bits()],
        normal: [4.0_f32.to_bits(); 3],
        tangent: [5.0_f32.to_bits(); 3],
        ray: [6.0_f32.to_bits(); 3],
        entity: 0x8000_0012,
        valid: false,
        hit: false,
    };
    assert_eq!(
        std::array::from_fn::<_, 7, _>(|slot| result.value(slot)),
        [
            Value::Vector([1.0, 2.0, 3.0]),
            Value::Bool(false),
            Value::Bool(false),
            Value::Vector([0.0; 3]),
            Value::Vector([0.0; 3]),
            Value::Vector([0.0; 3]),
            Value::Entity(0x8000_0012),
        ]
    );
}

#[test]
fn strict_and_tolerant_owner_frames_carry_only_the_native_freeze_byte() {
    use crate::{
        codecs::{CodecTable, StatePayload},
        snapshot::{SnapshotEncoder, View},
    };
    let mut world = Floor::default();
    let mut component = component(&mut world, false);
    let graphs = Arc::clone(&component.graphs);
    let codecs = CodecTable::client();
    for expected in [0, 1] {
        if expected == 1 {
            message(&mut component, &mut world, 2);
        }
        for policy in [Unknowns::Refuse, Unknowns::Tolerate] {
            let encoder = SnapshotEncoder::new(&graphs, &codecs).with_unknowns(policy);
            let projected = encoder
                .project(component.snapshot().unwrap(), View::Owner)
                .unwrap();
            assert_eq!(
                projected.state_payload(1, 0).unwrap(),
                &StatePayload::from([("value".into(), Value::Integer(expected)),])
            );
            // An owner's binding must keep the variable's original own
            // value, not bake the selector's current result into that base.
            for id in 20..=26 {
                assert_eq!(
                    projected.instance_variable(1, id),
                    component.snapshot().unwrap().instances[&1]
                        .variables
                        .get(&id)
                );
            }
            // The class has no tail: its found point and other outputs are
            // volatile variable bindings, not an invented state payload.
            encoder.full(&projected).unwrap();
        }
    }
}
