use agent_usage_monitor::{
    client_capabilities::{Capability, Client, Denied, Origin, Route, check},
    dashboard::{Mode, Request, Source as Filter},
    ledger::{Batch, Candidate, Ledger},
    monitor::{HistoryRequest, Range, Scope, Tab, Tool},
    pricing::Tokens,
    sync::Source,
};
use serde_json::{json, to_value};

#[test]
fn the_same_model_and_response_id_stay_separate_in_both_dashboards() {
    let db = Ledger::open(":memory:").unwrap();
    let at = 1_735_689_600_000;
    let cases = [
        (
            "antigravity_app",
            Filter::AntigravityApp,
            Tool::AntigravityApp,
            7,
        ),
        (
            "antigravity_ide",
            Filter::AntigravityIde,
            Tool::AntigravityIde,
            9,
        ),
    ];
    for (source, _, _, output) in cases {
        db.commit(Batch {
            source,
            stream: "test",
            from: 0,
            through: 1,
            states: &[],
            events: &[Candidate {
                key: "same-response".into(),
                revision: 1,
                occurred_at_ms: Some(at),
                session: Some("private-conversation".into()),
                response: Some("same-response".into()),
                raw_model: Some("gemini-example".into()),
                tokens: Tokens {
                    output: Some(output),
                    ..Default::default()
                },
                ..Default::default()
            }],
        })
        .unwrap();
    }
    for (name, filter, tool, output) in cases {
        assert_eq!(to_value(filter).unwrap(), name);
        assert_eq!(to_value(tool).unwrap(), name);
        let old = db
            .read_dashboard(&Request {
                mode: Mode::Local,
                source: filter,
                page: 1,
                snapshot: None,
            })
            .unwrap();
        assert_eq!(old.summary.known_tokens, output.to_string());
        assert_eq!(old.rows.len(), 1);
        assert_eq!(old.rows[0].source, filter);
        let mut request = HistoryRequest {
            scope: Scope {
                source: Some(tool),
                range: Range::Today,
                zone: "UTC".into(),
                model: None,
            },
            tab: Tab::Usage,
            page: 1,
            snapshot: None,
        };
        let page = db.history(&request, at + 1000, "test").unwrap();
        assert_eq!(page.summary.records, 1);
        assert_eq!(page.summary.output, Some(output.to_string()));
        assert_eq!(page.summary.known_cost_usd, None);
        assert_eq!(page.summary.average_tok_s, None);
        assert_eq!(page.rows[0].generation_ms, None);
        assert!(
            !to_value(&page)
                .unwrap()
                .to_string()
                .contains("private-conversation")
        );
        request.scope.source = None;
        request.tab = Tab::Models;
        let all = db.history(&request, at + 1000, "test").unwrap();
        assert_eq!(all.groups.len(), 2);
        assert_eq!(all.summary.known_tokens.as_deref(), Some("16"));
    }
}

#[test]
fn separate_unobserved_registrations_never_authorize_a_version_or_route() {
    let registry: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/capabilities.json")).unwrap();
    for (source, key, name) in [
        (
            Source::AntigravityApp,
            "antigravity_app",
            "Google Antigravity App",
        ),
        (
            Source::AntigravityIde,
            "antigravity_ide",
            "Google Antigravity IDE",
        ),
    ] {
        let placeholder = registry["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["source"] == key && r["clientVersion"].is_null())
            .unwrap();
        assert_eq!(placeholder["client"], name);
        assert_eq!(
            placeholder["observation"]["authorization"],
            "not_authorized"
        );
        for field in [
            "historicalUsage",
            "completionTiming",
            "liveSpeed",
            "parentChildAttribution",
        ] {
            assert_eq!(placeholder["release"][field]["status"], json!("unverified"));
        }
        let client = Client {
            source,
            name,
            version: "synthetic",
            platform: "macOS",
            route: Route::AntigravityOriginal,
            origin: Origin::ConfirmedClient,
        };
        assert_eq!(
            check(client, Capability::HistoricalUsage),
            Err(Denied::NoExactMatch)
        );
        assert_eq!(
            check(client, Capability::LiveSpeed),
            Err(Denied::NoExactMatch)
        );
    }
}
