use serde_json::{json, Value};
use webtools_ipc::contract::is_valid_feature_invoke;
use webtools_ipc::projection::{parse_projection, projection_cache_value};

fn cases() -> Value {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/feature-boundaries.json"
    ))
    .unwrap()
}

#[test]
fn native_text_limits_count_utf8_bytes() {
    let fixtures = cases();
    for row in fixtures["text"].as_array().unwrap() {
        let mut request = fixtures["request"].clone();
        let text = row["unit"]
            .as_str()
            .unwrap()
            .repeat(row["count"].as_u64().unwrap() as usize)
            + row["suffix"].as_str().unwrap_or("");
        assert_eq!(text.len(), row["bytes"].as_u64().unwrap() as usize);
        request["context"] = json!({
            "type": "text", "source": row["source"], "text": text, "capturedAtUnixMs": 1
        });
        assert_eq!(
            is_valid_feature_invoke(&request),
            row["native"].as_bool().unwrap(),
            "{row}"
        );
    }
}

#[test]
fn file_selection_limits_agree_with_manager_and_sdk() {
    let fixtures = cases();
    for row in fixtures["files"].as_array().unwrap() {
        let mut request = fixtures["request"].clone();
        let items: Vec<_> = (0..row["count"].as_u64().unwrap())
            .map(|i| json!({"kind": "file", "path": format!(r"C:\test\{i}.txt")}))
            .collect();
        request["context"] = json!({
            "type": "files", "source": "explorer-selection", "items": items, "capturedAtUnixMs": 1
        });
        assert_eq!(
            is_valid_feature_invoke(&request),
            row["valid"].as_bool().unwrap(),
            "{row}"
        );
    }
}

#[test]
fn optional_fields_agree_with_manager() {
    let fixtures = cases();
    for row in fixtures["optional"].as_array().unwrap() {
        let mut request = fixtures["request"].clone();
        request
            .as_object_mut()
            .unwrap()
            .extend(row["fields"].as_object().unwrap().clone());
        assert_eq!(
            is_valid_feature_invoke(&request),
            row["valid"].as_bool().unwrap(),
            "{row}"
        );
    }
}

#[test]
fn legacy_projection_without_over_survives_cache_round_trip() {
    let mut legacy = cases()["legacyProjection"].clone();
    let parsed = parse_projection(&legacy).unwrap();
    assert!(!parsed.features[0].over);
    let cached = projection_cache_value(&parsed);
    assert_eq!(cached["features"][0]["ref"], legacy["features"][0]["ref"]);
    assert!(cached["features"][0].get("over").is_none());
    assert!(parse_projection(&cached).is_some());
    legacy["features"][0]["over"] = json!("false");
    assert!(parse_projection(&legacy).is_none());
}
