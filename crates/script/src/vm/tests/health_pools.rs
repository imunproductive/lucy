use super::*;

#[test]
fn a_health_change_handle_drains_one_pool_without_a_combat_hit() {
    use crate::vitals::Vitals;

    struct PoolWorld {
        vitals: Vitals,
        hits: usize,
    }
    impl World for PoolWorld {
        fn body_health(
            &self,
            _: Site,
            scope: HealthScope,
            kind: Option<PoolKind>,
            maximum: bool,
        ) -> Option<f64> {
            Some(self.vitals.scoped_amount(scope, kind, maximum))
        }
        fn drain_health_pool(&mut self, _: Site, pool: u32, amount: f64) -> Option<f64> {
            self.vitals.drain_pool(pool, amount)
        }
        fn modify_health(&mut self, _: HealthChange) -> bool {
            self.hits += 1;
            true
        }
    }
    let mut world = PoolWorld {
        vitals: Vitals::new(200.0, 0.0, 0.0),
        hits: 0,
    };
    let first = world
        .vitals
        .add_temporary_pool(PoolKind::Shields, 100.0, 100.0, None)
        .unwrap();
    let second = world
        .vitals
        .add_temporary_pool(PoolKind::Shields, 50.0, 50.0, None)
        .unwrap();
    let graphs = Arc::new(store(vec![graph(
        42,
        vec![
            node(
                0,
                "STUStatescriptEntry",
                None,
                json!({"m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
            ),
            node(
                1,
                "STUStatescriptStateModifyHealth",
                Some(0),
                json!({
                    "m_FA3ECC43":{"$":"STU_B5A0CAF0"},
                    "m_C744A524":{"$":"STUConfigVarDynamic", "m_identifier":100, "m_60DB8F99":1},
                    "m_7B2B3F5C":1,
                    "m_95F1FB0B":{"$":"STUConfigVarInt", "m_value":1},
                    "m_modifyHealth":{
                        "m_amount":{"$":"STUConfigVarInt", "m_value":125},
                        "m_93CDFD2F":1
                    }
                }),
            ),
        ],
        json!([1]),
        json!([0]),
    )]));
    let mut component = Component::start(
        graphs,
        SEARCHER,
        Variables::from([(100, Value::Integer(i64::from(first)))]),
        vec![Root::new(1, 42)],
        0,
        &mut world,
        MAX_INIT_WORK,
    )
    .unwrap();
    for frame in 1..=64 {
        component.advance_frame(frame, &mut world).unwrap();
    }
    assert_eq!(world.vitals.pool_current(first), Some(0.0));
    assert_eq!(world.vitals.pool_current(second), Some(50.0));
    assert_eq!(world.vitals.total(), 250.0);
    assert_eq!(world.hits, 0);
    assert!(component.snapshot().unwrap().assumptions.is_empty());
}
