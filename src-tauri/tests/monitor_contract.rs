use agent_usage_monitor::{
    dashboard::ReadError,
    monitor::{Collection, History, LiveView},
};
use serde_json::Value;

#[test]
fn alpha_examples_keep_nulls_separate_from_failures_across_the_desktop_bridge() {
    let cases: Value = serde_json::from_str(include_str!("fixtures/alpha/bridge.json")).unwrap();
    for name in ["ready", "empty"] {
        let case = &cases[name];
        for (field, result) in [
            ("collection", round_trip::<Collection>(&case["collection"])),
            ("history", round_trip::<History>(&case["history"])),
            ("live", round_trip::<LiveView>(&case["live"])),
        ] {
            assert_eq!(result, case[field]);
        }
    }
    assert_eq!(
        cases["failed"]["history"],
        serde_json::to_value(ReadError::SnapshotExpired).unwrap()
    );
    for field in ["live", "collection"] {
        assert_eq!(
            cases["failed"][field],
            serde_json::to_value(ReadError::LedgerUnavailable).unwrap()
        );
    }
}

fn round_trip<T: serde::de::DeserializeOwned + serde::Serialize>(value: &Value) -> Value {
    serde_json::to_value(serde_json::from_value::<T>(value.clone()).unwrap()).unwrap()
}

#[test]
fn desktop_queries_have_no_file_sql_or_write_parameters_or_live_snapshot() {
    use agent_usage_monitor::monitor::Query;
    use serde_json::json;
    let scope = json!({"range":{"kind":"today"}, "zone":"UTC", "source":null,"model":null});
    let parse = |value| serde_json::from_value::<Query>(value);
    for query in [
        json!({"query":"collection"}),
        json!({"query":"live","scope":scope}),
        json!({"query":"history","scope":scope,"tab":"usage","page":1,"snapshot":null}),
    ] {
        assert!(parse(query.clone()).is_ok());
        for name in ["path", "sql", "sync", "nowMs", "profile"] {
            let mut extra = query.clone();
            extra[name] = json!("not-allowed");
            assert!(parse(extra).is_err());
        }
    }
    assert!(parse(json!({"query":"live","scope":scope,"snapshot":null})).is_err());
    assert!(parse(json!({"query":"sync"})).is_err());
}
