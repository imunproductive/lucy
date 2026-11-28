//! Named Anim output channels from compiled pose metadata (build104319).
//!
//! `E5CCA0` selects adjacent pose frames; `AC8970` chooses the greater
//! weight (the later frame wins a tie). `BD0850` reads that frame's bit
//! for each key/value pair from `STU_7C02B6CA`. These are graph outputs,
//! not emote-specific events or reload times.

use lucy_stu::{Asset, Object, Value};
use serde_json::{Value as Json, json};

use super::{field, integer, items};

/// The leaf's named-channel metadata, independent of its scalar/vector row.
/// No pose or no named channels is a known empty answer (`null`).
pub(super) fn derive(set: &Asset, data: &Object, leaf: &Object) -> Option<Json> {
    let pose = integer(leaf, 0xDCE0_A21F);
    let frames = integer(leaf, 0x3A9A_1E85);
    if pose < 0 || frames == 0 {
        return Some(Json::Null);
    }
    let Some(model) = set
        .root()
        .and_then(|root| field(root, 0xD146_7FCA))
        .and_then(|model| set.resolve(model))
    else {
        return Some(Json::Null);
    };
    let Some(pose) = usize::try_from(pose)
        .ok()
        .and_then(|index| items(model, 0xA76B_4746).get(index))
        .and_then(|pose| set.resolve(pose))
    else {
        return Some(Json::Null);
    };
    let Some(channels) = field(pose, 0x0B5E_9CF6).and_then(|channels| set.resolve(channels)) else {
        return Some(Json::Null);
    };
    let keys = unsigneds(channels, 0x5B17_0D24)?;
    if keys.is_empty() {
        return Some(Json::Null);
    }
    let words = unsigneds(channels, 0xDC71_6AAF)?;
    let number = |hash| match field(leaf, hash) {
        Some(Value::Float(value)) if value.is_finite() => Some(*value as f32),
        _ => None,
    };
    Some(json!({
        "keys": keys,
        "words": words,
        "bit_count": integer(channels, 0x696E_73AD),
        "frames": frames,
        "driver": integer(leaf, 0xBD47_9886),
        "clock": uses_clock(data, model, integer(leaf, 0xBD47_9886)),
        "scale": number(0xD3E2_9FB8)?,
        "offset": number(0xBF69_6542)?,
        "wrap": integer(leaf, 0x866D_5A74) != 0,
    }))
}

/// Resolve the compiled driver through its model parameter. `B1B570`
/// strips the high type bit and `B1CD30` maps parameter46 to the
/// normalized animation request clock (+16). Unrelated inputs and the
/// query context's separate direct-time slot are not that clock.
fn uses_clock(data: &Object, model: &Object, driver: i64) -> bool {
    if driver == 0 || driver == 255 {
        return false;
    }
    let parameter = items(data, 0x61EE_7BBB)
        .get(usize::try_from(driver - 1).unwrap_or(usize::MAX))
        .and_then(|index| match index {
            Value::Int(index) => usize::try_from(*index).ok(),
            Value::UInt(index) => usize::try_from(*index).ok(),
            _ => None,
        })
        .and_then(|index| items(model, 0xF9CA_7995).get(index))
        .and_then(|parameter| match parameter {
            Value::Int(parameter) => u32::try_from(*parameter).ok(),
            Value::UInt(parameter) => u32::try_from(*parameter).ok(),
            _ => None,
        });
    parameter.is_some_and(|parameter| parameter & 0x7FFF_FFFF == 0x2E)
}

fn unsigneds(object: &Object, hash: u32) -> Option<Vec<u64>> {
    items(object, hash)
        .iter()
        .map(|value| match value {
            Value::UInt(value) => Some(*value),
            Value::Int(value) => u64::try_from(*value).ok(),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_channels_come_from_the_pose_not_the_continuous_sample_row() {
        let channels = Object::new(
            0x7C02_B6CA,
            vec![
                (
                    0x5B17_0D24,
                    Value::Array(vec![Value::UInt(0x8814), Value::UInt(0x8815)]),
                ),
                (0xDC71_6AAF, Value::Array(vec![Value::UInt(0b10_00_01)])),
                (0x696E_73AD, Value::UInt(6)),
            ],
        );
        let pose = Object::new(0x978A_87DE, vec![(0x0B5E_9CF6, Value::Object(channels))]);
        let model = Object::new(
            0xB38E_3226,
            vec![(0xA76B_4746, Value::Array(vec![Value::Object(pose)]))],
        );
        let set = Asset {
            instances: vec![Some(Object::new(
                0,
                vec![(0xD146_7FCA, Value::Object(model))],
            ))],
        };
        let leaf = Object::new(
            0x3C8F_B392,
            vec![
                (0xDCE0_A21F, Value::Int(0)),
                (0x3A9A_1E85, Value::UInt(3)),
                (0xBD47_9886, Value::UInt(255)),
                (0xD3E2_9FB8, Value::Float(1.0)),
                (0xBF69_6542, Value::Float(0.0)),
            ],
        );
        let named = derive(&set, &Object::new(0, vec![]), &leaf).unwrap();
        assert_eq!(named["keys"], json!([0x8814, 0x8815]));
        assert_eq!(named["words"], json!([0b10_00_01]));
        assert_eq!(named["frames"], 3);
        assert_eq!(named["bit_count"], 6);
        assert_eq!(named["driver"], 255);
    }

    #[test]
    fn compiled_clock_drivers_resolve_by_parameter_not_emote_identity() {
        let data = Object::new(
            0x7D00_A73D,
            vec![(
                0x61EE_7BBB,
                Value::Array(vec![Value::Int(0), Value::Int(2), Value::Int(1)]),
            )],
        );
        let model = Object::new(
            0xB38E_3226,
            vec![(
                0xF9CA_7995,
                Value::Array(vec![
                    Value::UInt(0x8000_00B6),
                    Value::UInt(0x8000_002E),
                    Value::UInt(0x8000_0014),
                ]),
            )],
        );
        assert!(!uses_clock(&data, &model, 0));
        assert!(!uses_clock(&data, &model, 255));
        assert!(!uses_clock(&data, &model, 1));
        assert!(!uses_clock(&data, &model, 2));
        assert!(uses_clock(&data, &model, 3));
    }

    #[test]
    fn absent_pose_metadata_is_known_empty_not_an_unreadable_sample() {
        let set = Asset {
            instances: vec![Some(Object::new(
                0,
                vec![(0xD146_7FCA, Value::Object(Object::new(0xB38E_3226, vec![])))],
            ))],
        };
        let data = Object::new(0x7D00_A73D, vec![]);
        for index in [0, 65535] {
            let leaf = Object::new(
                0x3C8F_B392,
                vec![
                    (0xDCE0_A21F, Value::Int(index)),
                    (0x3A9A_1E85, Value::UInt(1)),
                ],
            );
            assert_eq!(derive(&set, &data, &leaf), Some(Json::Null));
        }
    }
}
