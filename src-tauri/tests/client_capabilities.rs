use agent_usage_monitor::{
    client_capabilities::{Capability, Client, Denied, Origin, Route, check},
    sync::Source,
};

const KIMI: Client<'static> = Client {
    source: Source::Kimi,
    name: "Kimi Code Desktop",
    version: "1.7.1",
    platform: "macOS",
    route: Route::KimiCliProxyApi,
    origin: Origin::ConfirmedClient,
};
const CODEX: Client<'static> = Client {
    source: Source::Codex,
    name: "Codex Desktop",
    version: "26.1215.22330",
    platform: "macOS",
    route: Route::CodexOfficialDirect,
    origin: Origin::ConfirmedClient,
};

fn reject_all(client: Client<'_>, reason: Denied) {
    for capability in [
        Capability::HistoricalUsage,
        Capability::MeasuredCompletionTiming,
        Capability::EstimatedCompletionTiming,
        Capability::ActivityBeforeTerminal,
        Capability::OutputCountsBeforeTerminal,
        Capability::LiveSpeed,
        Capability::ParentChildAttribution,
    ] {
        assert_eq!(check(client, capability), Err(reason), "{capability:?}");
    }
}

#[test]
fn neither_following_nor_static_observation_authorizes_any_capability() {
    reject_all(KIMI, Denied::Unverified);
    reject_all(CODEX, Denied::Unverified);
    reject_all(
        Client {
            version: "26.1212.42035",
            ..CODEX
        },
        Denied::StaticOnly,
    );
}

#[test]
fn exact_labels_on_a_synthetic_or_ambiguous_input_are_not_evidence() {
    for origin in [Origin::Synthetic, Origin::Unknown, Origin::Ambiguous] {
        for client in [KIMI, CODEX] {
            reject_all(Client { origin, ..client }, Denied::UnconfirmedClient);
        }
    }
}

#[test]
fn no_route_inference_or_substitution() {
    for (client, wrong_route) in [
        (KIMI, Route::CodexOfficialDirect),
        (CODEX, Route::KimiCliProxyApi),
    ] {
        for route in [Route::Unknown, wrong_route] {
            reject_all(Client { route, ..client }, Denied::RouteMismatch);
        }
    }
}

#[test]
fn never_fall_back_to_a_neighboring_version_another_client_or_a_placeholder() {
    for version in ["", "*", "1.7", "1.7.1 ", "1.7.1.0", "1.7.2", CODEX.version] {
        reject_all(Client { version, ..KIMI }, Denied::NoExactMatch);
    }
    for platform in ["", "macos", "Windows", "Linux"] {
        reject_all(Client { platform, ..CODEX }, Denied::NoExactMatch);
    }
    for client in [
        Client {
            name: "Kimi Code CLI",
            ..KIMI
        },
        Client {
            name: "Codex",
            ..CODEX
        },
        Client {
            source: Source::Kimi,
            ..CODEX
        },
        Client {
            source: Source::Claude,
            name: "Claude Code",
            version: "",
            route: Route::Unknown,
            ..KIMI
        },
    ] {
        reject_all(client, Denied::NoExactMatch);
    }
}
