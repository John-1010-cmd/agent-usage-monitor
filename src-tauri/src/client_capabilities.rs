//! Read-only release policy for trusted Rust callers. It grants no file access,
//! authenticates no log and supplies no per-event identity or metering evidence.
//! Never infer the client or route from a shared file layout or a version label.

use crate::sync::Source;

// A reviewed adapter independently establishes the owner of a frozen file
// generation and the set of current, non-inherited calls it can attest.
// The callback sees only session and event identities, never prompt bytes.
// Do not populate this from a renderer, a filename or a version match.
pub(crate) struct HistoryProfile {
    pub source: Source,
    pub session: String,
    pub independent: fn(&str, &str) -> bool,
    pub input_verified: bool,
    pub event_time_verified: bool,
    pub terminal_model_verified: bool,
    pub auxiliary_only: bool,
}
pub(crate) type HistoryProvider = fn(&crate::discovery::Candidate) -> Option<HistoryProfile>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    KimiCliProxyApi,
    CodexOfficialDirect,
    /// Exact client and route still require independent versioned evidence.
    AntigravityOriginal,
    Unknown,
}

/// The caller must establish the provenance independently of the payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    ConfirmedClient,
    Synthetic,
    Unknown,
    Ambiguous,
}

#[derive(Clone, Copy)]
pub struct Client<'a> {
    pub source: Source,
    pub name: &'a str,
    pub version: &'a str,
    pub platform: &'a str,
    pub route: Route,
    pub origin: Origin,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    HistoricalUsage,
    MeasuredCompletionTiming,
    EstimatedCompletionTiming,
    ActivityBeforeTerminal,
    OutputCountsBeforeTerminal,
    LiveSpeed,
    ParentChildAttribution,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Denied {
    UnconfirmedClient,
    NoExactMatch,
    AmbiguousRegistration,
    RouteMismatch,
    StaticOnly,
    Unverified,
}

// Only these selected fields enter the application. The source registry also
// contains free-form observer and scope notes, so it belongs in tests only.
// A route agreement is not independent confirmation of the actual route.
#[derive(Clone, Copy)]
struct Registration {
    source: Source,
    name: &'static str,
    version: &'static str,
    platform: &'static str,
    agreed_route: Route,
    observed: bool,
    reviewed_route: Option<Route>,
    released: &'static [Capability],
    history: Option<HistoryProvider>,
}

// Update only after reviewing the matching AC0 evidence in capabilities.json.
// Never project null-version placeholders or scenario/replay attestations.
const REGISTRY: &[Registration] = &[
    Registration {
        source: Source::Kimi,
        name: "Kimi Code Desktop",
        version: "1.7.1",
        platform: "macOS",
        agreed_route: Route::KimiCliProxyApi,
        observed: true,
        reviewed_route: None,
        released: &[],
        history: None,
    },
    Registration {
        source: Source::Codex,
        name: "Codex Desktop",
        version: "26.1212.42035",
        platform: "macOS",
        agreed_route: Route::CodexOfficialDirect,
        observed: false,
        reviewed_route: None,
        released: &[],
        history: None,
    },
    Registration {
        source: Source::Codex,
        name: "Codex Desktop",
        version: "26.1215.22330",
        platform: "macOS",
        agreed_route: Route::CodexOfficialDirect,
        observed: true,
        reviewed_route: None,
        released: &[],
        history: None,
    },
];

/// Check one exact capability. A rejection never selects an older version,
/// another route, an estimated time, or a different capability.
pub fn check(client: Client<'_>, capability: Capability) -> Result<(), Denied> {
    if capability == Capability::HistoricalUsage {
        return provider(REGISTRY, client).map(|_| ());
    }
    decide(REGISTRY, client, capability)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn history_provider(client: Client<'_>) -> Result<HistoryProvider, Denied> {
    provider(REGISTRY, client)
}

fn provider(records: &[Registration], client: Client<'_>) -> Result<HistoryProvider, Denied> {
    reviewed(records, client, Capability::HistoricalUsage)?
        .history
        .ok_or(Denied::Unverified)
}

fn decide(
    records: &[Registration],
    client: Client<'_>,
    capability: Capability,
) -> Result<(), Denied> {
    reviewed(records, client, capability).map(|_| ())
}

fn reviewed(
    records: &[Registration],
    client: Client<'_>,
    capability: Capability,
) -> Result<Registration, Denied> {
    use Capability::*;
    if client.origin != Origin::ConfirmedClient {
        return Err(Denied::UnconfirmedClient);
    }
    // The registry key excludes the route and display name. A conflicting row
    // under that key must not be resolved by picking the more permissive one.
    let mut matches = records.iter().filter(|r| {
        (r.source, r.version, r.platform) == (client.source, client.version, client.platform)
    });
    let record = matches.next().ok_or(Denied::NoExactMatch)?;
    if matches.next().is_some() {
        return Err(Denied::AmbiguousRegistration);
    }
    if record.name != client.name {
        return Err(Denied::NoExactMatch);
    }
    if client.route == Route::Unknown || client.route != record.agreed_route {
        return Err(Denied::RouteMismatch);
    }
    if !record.observed {
        return Err(Denied::StaticOnly);
    }
    let permits = |item| record.released.contains(&item);
    if record.reviewed_route != Some(client.route) || !permits(capability) {
        return Err(Denied::Unverified);
    }
    match capability {
        LiveSpeed if !permits(ActivityBeforeTerminal) || !permits(OutputCountsBeforeTerminal) => {
            Err(Denied::Unverified)
        }
        MeasuredCompletionTiming if permits(EstimatedCompletionTiming) => {
            Err(Denied::AmbiguousRegistration)
        }
        EstimatedCompletionTiming if permits(MeasuredCompletionTiming) => {
            Err(Denied::AmbiguousRegistration)
        }
        _ => Ok(*record),
    }
}

#[cfg(test)]
mod tests {
    use super::{Capability::*, *};

    #[test]
    fn production_projection_matches_every_versioned_record() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/capabilities.json")).unwrap();
        assert_eq!(registry["schemaVersion"], 1);
        let records = registry["records"].as_array().unwrap();
        let mut unpaired = REGISTRY.to_vec();
        for record in records {
            if record["clientVersion"].is_null() {
                assert!(record["platform"].is_null());
                continue;
            }
            let index = unpaired
                .iter()
                .position(|r| {
                    record["source"] == r.source.name()
                        && record["client"] == r.name
                        && record["clientVersion"] == r.version
                        && record["platform"] == r.platform
                })
                .expect("version missing from the reviewed projection");
            let entry = unpaired.swap_remove(index);
            assert_eq!(entry.platform, "macOS");
            let (route, description) = match (entry.source, entry.observed) {
                (Source::Kimi, true) => (
                    Route::KimiCliProxyApi,
                    "按约定沿用既有 CLI Proxy API；只观察本地文件，路由类别未独立核验。",
                ),
                (Source::Codex, true) => (
                    Route::CodexOfficialDirect,
                    "按约定沿用官方直连；只观察本地文件，路由类别未独立核验。",
                ),
                (Source::Codex, false) => (
                    Route::CodexOfficialDirect,
                    "设计路径为官方直连，静态检查未核实路由。",
                ),
                _ => panic!("review the new original route"),
            };
            assert_eq!(record["originalRoute"], description);
            assert_eq!(entry.agreed_route, route);
            assert_eq!(entry.reviewed_route, None);
            let observation = &record["observation"];
            if entry.observed {
                assert_eq!(observation["status"], "observed");
                assert_eq!(observation["authorization"], "authorized");
            } else {
                assert_eq!(record["staticCheck"]["kind"], "single_file");
                assert_eq!(observation["status"], "not_observed");
                assert_eq!(observation["authorization"], "not_authorized");
            }
            let release = &record["release"];
            for field in [
                "historicalUsage",
                "completionTiming",
                "liveSpeed",
                "parentChildAttribution",
            ] {
                assert_eq!(release[field]["status"], "unverified");
            }
            for field in ["activityBeforeTerminal", "outputCountsBeforeTerminal"] {
                assert_eq!(release["liveSpeed"][field], "unverified");
            }
            assert!(entry.released.is_empty());
            assert!(entry.history.is_none());
        }
        assert!(unpaired.is_empty());
    }

    #[test]
    fn hypothetical_review_is_scoped_and_never_overrides_a_conflict() {
        let client = Client {
            source: Source::Kimi,
            name: "Test client",
            version: "test",
            platform: "test",
            route: Route::KimiCliProxyApi,
            origin: Origin::ConfirmedClient,
        };
        let mut record = Registration {
            source: client.source,
            name: client.name,
            version: client.version,
            platform: client.platform,
            agreed_route: client.route,
            observed: true,
            reviewed_route: None,
            released: &[HistoricalUsage],
            history: None,
        };
        assert_eq!(
            decide(&[record], client, HistoricalUsage),
            Err(Denied::Unverified)
        );
        record.reviewed_route = Some(client.route);
        assert_eq!(decide(&[record], client, HistoricalUsage), Ok(()));
        assert_eq!(provider(&[record], client).err(), Some(Denied::Unverified));
        record.history = Some(|_| None);
        assert!(provider(&[record], client).is_ok());
        assert_eq!(
            provider(&[record, record], client).err(),
            Some(Denied::AmbiguousRegistration)
        );
        assert_eq!(
            decide(&[record, record], client, HistoricalUsage),
            Err(Denied::AmbiguousRegistration)
        );
        for other in [ParentChildAttribution, MeasuredCompletionTiming, LiveSpeed] {
            assert_eq!(decide(&[record], client, other), Err(Denied::Unverified));
        }
        record.released = &[EstimatedCompletionTiming, ActivityBeforeTerminal, LiveSpeed];
        assert_eq!(decide(&[record], client, EstimatedCompletionTiming), Ok(()));
        assert_eq!(
            decide(&[record], client, MeasuredCompletionTiming),
            Err(Denied::Unverified)
        );
        assert_eq!(
            decide(&[record], client, LiveSpeed),
            Err(Denied::Unverified)
        );
        record.released = &[
            ActivityBeforeTerminal,
            OutputCountsBeforeTerminal,
            LiveSpeed,
        ];
        assert_eq!(decide(&[record], client, LiveSpeed), Ok(()));
        record.released = &[EstimatedCompletionTiming, MeasuredCompletionTiming];
        assert_eq!(
            decide(&[record], client, MeasuredCompletionTiming),
            Err(Denied::AmbiguousRegistration)
        );
    }
}
