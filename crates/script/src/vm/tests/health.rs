use super::*;

/// Mode zero with a duration is one finite change, not an instant blow
/// (Roadhog 0240, Mei 05FE, Ana 0B95). Its final fractional frame must not
/// exceed the authored total, and completion must release the state.
#[test]
fn a_finite_health_change_spreads_one_total_then_finishes() {
    for heal in [false, true] {
        let modify = json!({
            "m_FA3ECC43":{"$":"STU_B5A0CAF0"},
            "m_7B2B3F5C":0,
            "m_95F1FB0B":{"$":"STUConfigVarFloat","m_value":0.05},
            "m_modifyHealth":{
                "m_amount":{"$":"STUConfigVarInt","m_value":300},
                "m_93CDFD2F":i32::from(!heal)
            }
        });
        let graphs = Arc::new(store(vec![graph(
            42,
            vec![
                node(
                    0,
                    "STUStatescriptEntry",
                    None,
                    json!({"m_outPlug":plug(&[(1, "m_beginPlug")], &[])}),
                ),
                node(1, "STUStatescriptStateModifyHealth", Some(0), modify),
            ],
            json!([1]),
            json!([0]),
        )]));
        let mut world = Healer::default();
        let mut component = Component::start(
            Arc::clone(&graphs),
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut world,
            MAX_INIT_WORK,
        )
        .unwrap();
        assert!(world.changes.is_empty());
        component.advance_frame(1, &mut world).unwrap();
        assert_eq!(world.changes.len(), 1);
        assert_eq!(
            world.changes[0].amount,
            300.0 * (31.0 / 1000.0 / f64::from(0.05_f32))
        );
        assert_eq!(world.changes[0].heal, heal);
        for frame in 2..=10 {
            component.advance_frame(frame, &mut world).unwrap();
        }
        assert_eq!(world.changes.len(), 3);
        assert_eq!(
            world
                .changes
                .iter()
                .map(|change| change.amount)
                .sum::<f64>(),
            300.0
        );
        assert!(!component.snapshot().unwrap().instances[&1].states[&0].active);
        // Ending the graph cancels the unpaid part of the authored total.
        let mut cancelled_world = Healer::default();
        let mut cancelled = Component::start(
            graphs,
            SEARCHER,
            Variables::new(),
            vec![Root::new(1, 42)],
            0,
            &mut cancelled_world,
            MAX_INIT_WORK,
        )
        .unwrap();
        cancelled.advance_frame(1, &mut cancelled_world).unwrap();
        cancelled.destroy_instance(1, &mut cancelled_world).unwrap();
        for frame in 2..=10 {
            cancelled
                .advance_frame(frame, &mut cancelled_world)
                .unwrap();
        }
        assert_eq!(cancelled_world.changes.len(), 1);
        assert_eq!(
            cancelled_world.changes[0].amount,
            300.0 * (31.0 / 1000.0 / f64::from(0.05_f32))
        );
    }
}
