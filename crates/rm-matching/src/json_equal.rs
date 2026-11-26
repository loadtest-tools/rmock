// SPDX-License-Identifier: Apache-2.0

use serde_json::{Number, Value};

/// Compares JSON values with Rmock-compatible flags.
pub fn json_equal(
    expected: &Value,
    actual: &Value,
    ignore_array_order: bool,
    ignore_extra_elements: bool,
) -> bool {
    match (expected, actual) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(left), Value::Bool(right)) => left == right,
        (Value::String(left), Value::String(right)) => left == right,
        (Value::Number(left), Value::Number(right)) => numbers_equal(left, right),
        (Value::Object(left), Value::Object(right)) => {
            if !ignore_extra_elements && left.len() != right.len() {
                return false;
            }
            left.iter().all(|(key, expected_value)| {
                right.get(key).is_some_and(|actual_value| {
                    json_equal(
                        expected_value,
                        actual_value,
                        ignore_array_order,
                        ignore_extra_elements,
                    )
                })
            })
        }
        (Value::Array(left), Value::Array(right)) => {
            if left.len() != right.len() {
                return false;
            }
            if ignore_array_order {
                unordered_arrays_equal(left, right, ignore_extra_elements)
            } else {
                left.iter().zip(right).all(|(left, right)| {
                    json_equal(left, right, ignore_array_order, ignore_extra_elements)
                })
            }
        }
        _ => false,
    }
}

fn numbers_equal(left: &Number, right: &Number) -> bool {
    match (left.as_f64(), right.as_f64()) {
        (Some(left), Some(right)) => left == right,
        _ => left.to_string() == right.to_string(),
    }
}

fn unordered_arrays_equal(
    expected: &[Value],
    actual: &[Value],
    ignore_extra_elements: bool,
) -> bool {
    let mut used = vec![false; actual.len()];
    match_from(expected, actual, &mut used, 0, ignore_extra_elements)
}

fn match_from(
    expected: &[Value],
    actual: &[Value],
    used: &mut [bool],
    index: usize,
    ignore_extra_elements: bool,
) -> bool {
    if index == expected.len() {
        return true;
    }

    for (actual_index, candidate) in actual.iter().enumerate() {
        if used[actual_index] {
            continue;
        }
        if json_equal(&expected[index], candidate, true, ignore_extra_elements) {
            used[actual_index] = true;
            if match_from(expected, actual, used, index + 1, ignore_extra_elements) {
                return true;
            }
            used[actual_index] = false;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::json_equal;

    #[test]
    fn compares_objects_and_numbers() {
        assert!(json_equal(
            &json!({ "a": 1, "b": true }),
            &json!({ "b": true, "a": 1.0 }),
            false,
            false
        ));
        assert!(!json_equal(
            &json!({ "a": 1 }),
            &json!({ "a": 2 }),
            false,
            false
        ));
    }

    #[test]
    fn supports_ignore_array_order() {
        assert!(json_equal(
            &json!([1, 2, 3]),
            &json!([3, 1, 2]),
            true,
            false
        ));
        assert!(!json_equal(
            &json!([1, 2, 3]),
            &json!([3, 1, 2]),
            false,
            false
        ));
    }

    #[test]
    fn supports_ignore_extra_object_elements() {
        assert!(json_equal(
            &json!({ "a": 1 }),
            &json!({ "a": 1, "b": 2 }),
            false,
            true
        ));
        assert!(!json_equal(
            &json!({ "a": 1 }),
            &json!({ "a": 1, "b": 2 }),
            false,
            false
        ));
    }
}
