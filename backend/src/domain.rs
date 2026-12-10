use crate::{
    error::{ApiError, Result},
    model::*,
};
use serde_json::Value;
use std::collections::BTreeSet;

pub const COLLECTIONS: [&str; 4] = ["garments", "children", "locations", "saleListings"];

pub fn apply_changes(state: &mut HouseholdState, changes: &[Change]) -> Result<()> {
    let before = state.clone();
    let mut value = serde_json::to_value(&*state)?;
    for change in changes {
        patch(&mut value, change)?;
    }
    *state = serde_json::from_value(value)?;
    crate::clothing::invalidate_approvals(&before, state);
    validate(state)
}
pub fn apply_history_changes(state: &mut HouseholdState, changes: &[Change]) -> Result<()> {
    let mut value = serde_json::to_value(&*state)?;
    for change in changes {
        patch(&mut value, change)?;
    }
    *state = serde_json::from_value(value)?;
    validate(state)
}
fn patch(state: &mut Value, change: &Change) -> Result<()> {
    if !COLLECTIONS.contains(&change.collection.as_str()) {
        return Err(ApiError::bad("This field cannot be edited directly."));
    }
    if change.key.len() > 100 || change.field.as_ref().is_some_and(|field| field.len() > 100) {
        return Err(ApiError::bad("Invalid change key."));
    }
    let list = state[&change.collection]
        .as_array_mut()
        .ok_or_else(|| ApiError::bad("Invalid collection."))?;
    let position = list
        .iter()
        .position(|entry| entry["id"].as_str() == Some(&change.key));
    if let Some(field) = &change.field {
        let entry = position
            .map(|index| &mut list[index])
            .ok_or_else(ApiError::conflict)?;
        return replace(&mut entry[field], &change.before, &change.after);
    }
    let current = position
        .map(|index| list[index].clone())
        .unwrap_or(Value::Null);
    // Older offline clothing edits predate AI review metadata. Apply
    // serde defaults before comparison, without weakening edit guards.
    let normalize = |value: &Value| -> Result<Value> {
        if change.collection == "garments" && !value.is_null() {
            Ok(serde_json::to_value(serde_json::from_value::<
                crate::clothing::Garment,
            >(value.clone())?)?)
        } else {
            Ok(value.clone())
        }
    };
    if json_equal(&current, &normalize(&change.after)?) {
        return Ok(());
    }
    if !json_equal(&current, &normalize(&change.before)?) {
        return Err(ApiError::conflict());
    }
    if change.after.is_null() {
        if let Some(index) = position {
            list.remove(index);
        }
    } else {
        if change.after["id"].as_str() != Some(&change.key) {
            return Err(ApiError::bad("Entry IDs cannot change."));
        }
        if let Some(index) = position {
            list[index] = change.after.clone();
        } else {
            list.push(change.after.clone());
        }
    }
    Ok(())
}
// JavaScript serializes whole f64 quantities as integers. Compare their numeric
// values recursively without rounding distinct large integers through f64.
pub fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) if a.is_f64() != b.is_f64() => {
            let (float, integer) = if a.is_f64() {
                (a.as_f64().unwrap(), b)
            } else {
                (b.as_f64().unwrap(), a)
            };
            if float.fract() != 0.0 {
                return false;
            }
            if let Some(value) = integer.as_i64() {
                float >= i64::MIN as f64 && float < i64::MAX as f64 && float as i64 == value
            } else if let Some(value) = integer.as_u64() {
                float >= 0.0 && float < u64::MAX as f64 && float as u64 == value
            } else {
                false
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| json_equal(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, a)| b.get(key).is_some_and(|b| json_equal(a, b)))
        }
        _ => a == b,
    }
}

fn replace(current: &mut Value, before: &Value, after: &Value) -> Result<()> {
    if json_equal(current, after) {
        return Ok(());
    }
    if !json_equal(current, before) {
        return Err(ApiError::conflict());
    }
    *current = after.clone();
    Ok(())
}

pub fn changes(before: &HouseholdState, after: &HouseholdState) -> Result<Vec<Change>> {
    let a = serde_json::to_value(before)?;
    let b = serde_json::to_value(after)?;
    let mut result = vec![];
    for collection in COLLECTIONS {
        let old = a[collection].as_array().expect("model array");
        let new = b[collection].as_array().expect("model array");
        let keys = old
            .iter()
            .chain(new)
            .filter_map(|item| item["id"].as_str())
            .collect::<BTreeSet<_>>();
        for key in keys {
            let before = old
                .iter()
                .find(|item| item["id"].as_str() == Some(key))
                .cloned()
                .unwrap_or(Value::Null);
            let after = new
                .iter()
                .find(|item| item["id"].as_str() == Some(key))
                .cloned()
                .unwrap_or(Value::Null);
            if !json_equal(&before, &after) {
                result.push(Change {
                    collection: collection.into(),
                    key: key.into(),
                    field: None,
                    before,
                    after,
                });
            }
        }
    }
    Ok(result)
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && !matches!(id, "__proto__" | "constructor" | "prototype")
        && id.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
}
pub fn valid_image(image: &str) -> bool {
    image.strip_prefix("/api/images/").is_some_and(valid_id)
}
pub fn validate(state: &HouseholdState) -> Result<()> {
    crate::clothing::validate(state)?;
    if serde_json::to_vec(state)?.len() > 4 * 1024 * 1024 {
        return Err(ApiError::bad("The household has exceeded its data limit."));
    }
    Ok(())
}
