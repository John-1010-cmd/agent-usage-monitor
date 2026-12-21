#![cfg(unix)]

use agent_usage_monitor::{
    antigravity_inspect::{Error, inspect, inspect_bytes},
    sync::Source,
};
use std::{
    fs::{self, DirBuilder},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

const APP: Source = Source::AntigravityApp;
const IDE: Source = Source::AntigravityIde;
const VERSION: &str = "42.3.19";
const LOG: &str = "brain/test-id/.system_generated/logs/transcript.jsonl";

struct Run(PathBuf);
impl Run {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
                "ag-inspect-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Self(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("create isolated inspection fixture: {e}"),
            }
        }
    }
    fn put(&self, home: &str, text: &[u8]) -> PathBuf {
        let path = self.0.join(home).join(LOG);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn projected_shapes_never_expose_values_or_search_message_bodies() {
    let run = Run::new();
    let body = br#"{"clientVersion":"42.3.19","conversationId":"test-id","responseId":"private-key","modelName":"private-model","timestamp":"private-time","usageMetadata":{"promptTokenCount":999999,"cachedContentTokenCount":0,"candidatesTokenCount":777777}}
{"payload":{"total_usage":{"input_tokens":987654,"output_tokens":1,"cache_creation_input_tokens":1}}}
{"type":"other","message":{"usage":{"output_tokens":999999}}}
{"content":"private text","tools":[{"model":"secret","usage":{"output":1}}]}
{"usage":{"unmapped":1}}
{"usage":{"output":1,"out\u0070ut":2}}
{"usage":{"output":3},"usage":{"output":1}}
{"usage":{"output":-2}}
not-json
{"usage":{"output":100}}"#;
    let path = run.put("antigravity", body);
    let report = inspect(APP, &path, VERSION).unwrap();
    assert_eq!(report.lines, 9);
    assert!(report.partial_tail);
    assert_eq!(
        (
            report.with_usage,
            report.without_usage,
            report.unknown,
            report.invalid
        ),
        (2, 1, 2, 4)
    );
    assert_eq!((report.input, report.output, report.cumulative), (2, 2, 1));
    assert_eq!((report.cache_read, report.cache_write), (1, 1));
    assert_eq!(
        (
            report.with_session,
            report.with_response,
            report.with_model,
            report.with_timestamp
        ),
        (1, 1, 1, 1)
    );
    let summary = format!("{report:?}{}", serde_json::to_string(&report).unwrap());
    for secret in [
        "private",
        "test-id",
        "999999",
        "987654",
        "777777",
        "42.3.19",
        "transcript.jsonl",
    ] {
        assert!(!summary.contains(secret));
    }
    assert_eq!(fs::read(path).unwrap(), body);
}

#[test]
fn version_client_layout_and_aliases_are_fail_closed() {
    let run = Run::new();
    let path = run.put("antigravity-ide", b"{\"usage\":{\"output\":1}}\n");
    assert_eq!(inspect(IDE, &path, VERSION).unwrap().output, 1);
    for bad in ["", "*", "unknown", "42.*", "42.3.19,42.3.20", " 42.3.19"] {
        assert_eq!(inspect(IDE, &path, bad), Err(Error::InvalidSelection));
    }
    for other in [APP, Source::Kimi, Source::Codex, Source::Claude] {
        assert_eq!(inspect(other, &path, VERSION), Err(Error::InvalidSelection));
    }
    for wrong in [
        PathBuf::from(LOG),
        run.put("antigravity-cli", b"{}\n"),
        path.with_file_name("other.jsonl"),
        path.parent().unwrap().to_owned(),
    ] {
        assert_eq!(inspect(IDE, &wrong, VERSION), Err(Error::InvalidSelection));
    }
    let mixed = run.put(
        "antigravity",
        b"{\"clientVersion\":\"42.3.19\"}\n{\"clientVersion\":\"42.3.20\"}\n",
    );
    assert_eq!(inspect(APP, &mixed, VERSION), Err(Error::MismatchedClient));
    fs::write(&mixed, b"{\"source\":\"antigravity_ide\"}\n").unwrap();
    assert_eq!(inspect(APP, &mixed, VERSION), Err(Error::MismatchedClient));
    let alias = run.0.join("alias");
    symlink(&run.0, &alias).unwrap();
    assert!(inspect(IDE, &alias.join("antigravity-ide").join(LOG), VERSION).is_err());
    fs::hard_link(&path, run.0.join("second")).unwrap();
    assert!(inspect(IDE, &path, VERSION).is_err());
}

#[test]
fn a_record_line_or_file_over_budget_rejects_the_whole_report() {
    let run = Run::new();
    let path = run.put("antigravity", &b"{}\n".repeat(512));
    assert_eq!(inspect(APP, &path, VERSION).unwrap().lines, 512);
    fs::write(&path, b"{}\n".repeat(513)).unwrap();
    assert_eq!(inspect(APP, &path, VERSION), Err(Error::TooLarge));
    fs::write(&path, vec![b'a'; 256 * 1024 + 1]).unwrap();
    assert_eq!(inspect(APP, &path, VERSION), Err(Error::TooLarge));
    fs::File::create(&path)
        .unwrap()
        .set_len(2 * 1024 * 1024 + 1)
        .unwrap();
    assert_eq!(inspect(APP, &path, VERSION), Err(Error::TooLarge));
}

#[test]
fn role_source_and_a_nested_google_response_are_not_client_claims() {
    let body = br#"{"source":"USER","type":"message","content":{"usageMetadata":{"promptTokenCount":10}}}
{"source":"model","payload":{"response":{"modelVersion":"hidden","responseId":"secret","usageMetadata":{"promptTokenCount":6,"candidatesTokenCount":2,"thoughtsTokenCount":3,"totalTokenCount":11,"cachedContentTokenCount":0}}}}
{"source":"assistant","client":"antigravity_app","response":{"usage_metadata":{"thoughts_token_count":0}}}
{"clientVersion":"42.3.19","response":{"payload":{"usageMetadata":{"totalTokenCount":17}}}}
{"tools":[{"usageMetadata":{"candidatesTokenCount":10}}],"response":{"parts":[{"usage":{"output":5}}]}}
"#;
    let report = inspect_bytes(APP, body, None).unwrap();
    assert_eq!(report, inspect_bytes(APP, body, Some(VERSION)).unwrap());
    assert_eq!(report.lines, 5);
    assert_eq!(report.invalid, 0);
    assert_eq!(report.role_source, 3);
    assert_eq!((report.with_client, report.with_client_version), (1, 1));
    assert_eq!((report.with_model, report.with_response), (1, 1));
    assert_eq!((report.input, report.output, report.total), (1, 1, 1));
    assert_eq!((report.thoughts, report.cache_read), (2, 1));
    assert_eq!((report.usage_metadata, report.with_usage), (2, 2));
    assert_eq!((report.without_usage, report.unknown), (1, 2));
    let summary = serde_json::to_string(&report).unwrap();
    for secret in ["hidden", "secret", "42.3.19", "assistant", "USER"] {
        assert!(!summary.contains(secret));
    }
}

#[test]
fn roles_never_override_a_client_or_version_conflict() {
    for wrong in [
        r#"{"source":"user","client":"antigravity_ide"}"#,
        r#"{"source":"assistant","payload":{"response":{"source":"antigravity-ide"}}}"#,
        r#"{"client":"user","source":"model"}"#,
        r#"{"source":"unrecognized","client":"unknown-app"}"#,
        r#"{"source":"unrecognized","payload":{"client":"antigravity_ide"}}"#,
        r#"{"source":"Codex Desktop"}"#,
        r#"{"source":"antigravity_ide","usage":{"input_tokens":-1}}"#,
        r#"{"source":"user","clientVersion":null}"#,
        r#"{"source":"user","client":{}}"#,
        r#"{"source":"antigravity_cli"}"#,
        r#"{"client_version":"42.3.19","payload":{"response":{"clientVersion":"1.2"}}}"#,
        r#"{"usage":{"output":-1},"client":"antigravity_ide"}"#,
        r#"{"clientVersion":"*"}"#,
    ] {
        let data = format!("{{\"type\":\"other\"}}\n{wrong}\n");
        for version in [Some(VERSION), None] {
            assert_eq!(
                inspect_bytes(APP, data.as_bytes(), version),
                Err(Error::MismatchedClient),
                "{wrong}"
            );
        }
    }
    let versions = b"{\"clientVersion\":\"1.2\"}\n{\"clientVersion\":\"2.3\"}\n";
    assert_eq!(
        inspect_bytes(IDE, versions, None),
        Err(Error::MismatchedClient)
    );
    let ide = b"{\"source\":\"antigravity-ide\",\"response\":{\"source\":\"system\"}}\n";
    let report = inspect_bytes(IDE, ide, None).unwrap();
    assert_eq!((report.with_client, report.role_source), (1, 1));
}

#[test]
fn malformed_envelopes_cannot_hide_later_client_or_version_claims() {
    for wrong in [
        r#"{"payload":null,"client":"antigravity_ide"}"#,
        r#"{"payload":[],"response":{"client":"antigravity_ide"}}"#,
        r#"{"response":"text","source":"antigravity_ide"}"#,
        r#"{"payload":{"response":true,"source":"antigravity_ide"}}"#,
        r#"{"source":null,"source":"antigravity_ide"}"#,
        r#"{"source":{"role":"model"},"payload":{"client":"antigravity_ide"}}"#,
        r#"{"source":["model"],"clientVersion":"22.2"}"#,
        r#"{"source":"model","usage":{"output":3,"source":"antigravity_ide"}}"#,
        r#"{"payload":{"usage":{"output":-1,"client":"antigravity_ide"}}}"#,
        r#"{"usage":-2,"response":{"usageMetadata":{"client_version":"22.2"}}}"#,
        r#"{"payload":42,"client":"antigravity_ide"}"#,
        r#"{"response":1.5,"client":"antigravity_ide"}"#,
    ] {
        let data =
            format!("{{\"clientVersion\":\"42.3.19\",\"usage\":{{\"output\":1}}}}\n{wrong}\n");
        for version in [Some(VERSION), None] {
            assert_eq!(
                inspect_bytes(APP, data.as_bytes(), version),
                Err(Error::MismatchedClient),
                "{wrong}"
            );
        }
    }
    let ide = b"{\"payload\":null,\"client\":\"antigravity_app\"}\n";
    assert_eq!(inspect_bytes(IDE, ide, None), Err(Error::MismatchedClient));
}

#[test]
fn recovery_ignores_opaque_values_and_never_salvages_malformed_records() {
    let data = br#"{"source":"model","usage":{"output":3}}
{"source":null,"client":"antigravity_app","usage":{"output":77}}
{"response":[{"client":"antigravity_ide"}],"usage":{"output":77}}
{"payload":null,"message":{"client":"antigravity_ide"}}
{"source":{"client":"antigravity_ide"},"client":"antigravity_app"}
{"usage":{"output":2,"source":"unrecognized"}}
"#;
    let report = inspect_bytes(APP, data, None).unwrap();
    assert_eq!(
        (report.lines, report.invalid, report.unknown_source),
        (6, 4, 1)
    );
    assert_eq!(
        (report.with_usage, report.output, report.role_source),
        (1, 1, 1)
    );
}

#[test]
fn unknown_emitter_quarantines_the_whole_record_but_keeps_other_roles() {
    let data = br#"{"source":"MODEL","type":"text","model":"private"}
{"type":"text","source":"system"}
{"source":"other","model":"private","time":12,"usage":{"output_tokens":300}}
{"source":"user","payload":{"source":"other","response":{"usageMetadata":{"promptTokenCount":17}}}}
{"source":"MODEL","usageMetadata":{"candidatesTokenCount":0}}
"#;
    let report = inspect_bytes(APP, data, Some(VERSION)).unwrap();
    assert_eq!(
        (report.lines, report.role_source, report.with_client),
        (5, 3, 0)
    );
    assert_eq!((report.unknown_source, report.unknown), (2, 2));
    assert_eq!((report.with_usage, report.without_usage), (1, 2));
    assert_eq!((report.input, report.output), (0, 1));
    assert_eq!((report.with_model, report.with_timestamp), (1, 0));
}

#[test]
fn memory_projection_enforces_the_same_limits_and_cannot_observe_other_clients() {
    for other in [Source::Kimi, Source::Codex, Source::Claude] {
        assert_eq!(
            inspect_bytes(other, b"{}\n", None),
            Err(Error::InvalidSelection)
        );
    }
    for version in ["", "current", "3.2.10 ", "2.2-beta"] {
        assert_eq!(
            inspect_bytes(APP, b"{}\n", Some(version)),
            Err(Error::InvalidSelection)
        );
    }
    let mut crlf = vec![b' '; 256 * 1024];
    crlf[..2].copy_from_slice(b"{}");
    crlf.extend_from_slice(b"\r\n");
    assert_eq!(inspect_bytes(IDE, &crlf, None).unwrap().lines, 1);
    for over in [
        [b"{}\n".repeat(512), b"{".to_vec()].concat(),
        [vec![b'a'; 256 * 1024], b"\r".to_vec()].concat(),
        crlf.repeat(8),
    ] {
        assert_eq!(inspect_bytes(APP, &over, None), Err(Error::TooLarge));
    }
}
