#![cfg(target_os = "macos")]

use agent_usage_monitor::local_prices::candidate_prices;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const DIR: &str =
    "Library/Application Support/io.github.john1010cmd.agentusagemonitor.candidate/Prices";
const READ: &str = "beta_status";
const WRITE: &str = "beta_save_prices";

// Never use the process home directory, even for absence or permission tests.
struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "candidate-prices-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn file(&self) -> PathBuf {
        self.0.join(DIR).join("reference-prices.json")
    }

    fn load(&self) -> Value {
        candidate_prices(&self.0, READ, json!({"action":"load"}))
    }

    fn save(&self, revision: &Value, entries: Value) -> Value {
        candidate_prices(
            &self.0,
            WRITE,
            json!({"action":"save","revision":revision,"entries":entries}),
        )
    }

    fn remove(&self, revision: &Value) -> Value {
        candidate_prices(
            &self.0,
            WRITE,
            json!({"action":"remove","revision":revision}),
        )
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn entries() -> Value {
    json!([
        {"scope":"all","model":"gpt-6.3-astra","rates":{
            "input":"999999999999999999","output":"1","cache":"0","write":null
        }},
        {"scope":"codex","model":"gpt-6.3-astra","rates":null},
        {"scope":"antigravity_app","model":"gemini-4-neon-xhigh","rates":{
            "input":"0","output":"15000000","cache":null,"write":"0"
        }}
    ])
}

fn empty() -> Value {
    json!({"status":"ok","revision":null,"entries":[]})
}

#[test]
fn app_opus_prices_round_trip_only_for_verified_levels() {
    let home = Home::new();
    for model in [
        "claude-opus-5-5",
        "claude-opus-5-5-low",
        "claude-opus-5-5-high-private",
        "private/claude-opus-5-5-medium",
    ] {
        let rules = json!([{"scope":"antigravity_app","model":model,"rates":null}]);
        assert_eq!(home.save(&Value::Null, rules), json!({"status":"invalid"}));
    }
    let rules = json!([
        {"scope":"antigravity_app","model":"claude-opus-5-5-high","rates":{
            "input":"1000000","output":"2000000","cache":"0","write":null
        }},
        {"scope":"all","model":"claude-opus-5-5-medium","rates":null},
    ]);
    assert_eq!(home.save(&Value::Null, rules.clone())["status"], "ok");
    assert_eq!(home.load()["entries"], rules);
}

#[test]
fn missing_settings_have_no_side_effects_and_remain_private_across_reloads() {
    let home = Home::new();
    assert_eq!(home.load(), empty());
    let missing = json!("a".repeat(64));
    assert_eq!(home.remove(&missing), json!({"status":"conflict"}));
    assert_eq!(home.save(&missing, entries()), json!({"status":"conflict"}));
    assert_eq!(fs::read_dir(&home.0).unwrap().count(), 0);

    let saved = home.save(&Value::Null, entries());
    assert_eq!(saved["status"], "ok");
    assert_eq!(saved["entries"], entries());
    let revision = saved["revision"].as_str().unwrap();
    assert_eq!(revision.len(), 64);
    assert!(
        revision
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    let file = home.file();
    let parent = file.parent().unwrap();
    assert_eq!(fs::metadata(parent).unwrap().mode() & 0o777, 0o700);
    let info = fs::metadata(&file).unwrap();
    assert_eq!(info.mode() & 0o777, 0o600);
    assert_eq!(info.nlink(), 1);
    let bytes = fs::read(&file).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"version":1,"entries":entries()})
    );
    // No in-process catalog or handle is passed into subsequent invocations.
    assert_eq!(home.load(), saved);
    assert_eq!(Home::new().load(), empty());
    assert_eq!(home.save(&saved["revision"], entries()), saved);
    assert_eq!(fs::metadata(&file).unwrap().ino(), info.ino());
    assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
}

#[test]
fn stale_windows_cannot_overwrite_remove_or_resurrect_replaced_settings() {
    let home = Home::new();
    let first = home.save(&Value::Null, entries());
    assert_eq!(first["status"], "ok");
    let conflict = json!({"status":"conflict"});
    assert_eq!(home.save(&Value::Null, entries()), conflict);
    let second = home.save(
        &first["revision"],
        json!([{"scope":"kimi","model":"kimi-k2.7","rates":null}]),
    );
    assert_eq!(second["status"], "ok");
    assert_ne!(second["revision"], first["revision"]);
    assert_eq!(home.save(&first["revision"], entries()), conflict);
    assert_eq!(home.remove(&first["revision"]), conflict);
    assert_eq!(home.load(), second);
    let other = home.0.join(DIR).join("other-document");
    fs::write(&other, b"untouched").unwrap();
    assert_eq!(home.remove(&second["revision"]), empty());
    assert!(!home.file().exists());
    assert_eq!(fs::read(other).unwrap(), b"untouched");
    assert_eq!(home.load(), empty());
    assert_eq!(home.remove(&second["revision"]), conflict);
    assert_eq!(home.save(&second["revision"], entries()), conflict);
    assert!(!home.file().exists());
}

#[test]
fn prices_reject_wrong_commands_extra_fields_versions_and_noncanonical_units_before_writing() {
    let home = Home::new();
    let invalid = json!({"status":"invalid"});
    let save = json!({"action":"save","revision":null,"entries":entries()});
    for (command, request) in [
        (READ, save.clone()),
        (READ, json!({"action":"remove","revision":"b".repeat(64)})),
        (READ, json!({"action":"load","path":"other"})),
        (WRITE, json!({"action":"load"})),
        (WRITE, json!({"action":"save","entries":entries()})),
        (WRITE, json!({"action":"remove","revision":null})),
        (WRITE, json!({"action":"remove","revision":"A".repeat(64)})),
        (WRITE, json!({"action":"remove","revision":"a".repeat(63)})),
        (
            WRITE,
            json!({"action":"save","revision":null,"entries":entries(),"path":"other"}),
        ),
        ("read_dashboard", save),
    ] {
        assert_eq!(candidate_prices(&home.0, command, request), invalid);
    }
    for bad in [
        json!([]),
        json!([entries()[0], entries()[0]]),
        json!([{"scope":"unknown","model":"gpt-5","rates":null}]),
        json!([{"scope":"kimi","model":"gpt-5"}]),
        json!([{"scope":"all","model":"gpt-5","rates":null,"path":"other"}]),
    ] {
        assert_eq!(home.save(&Value::Null, bad), invalid);
    }
    for model in [
        "private-alias",
        "gpt-family",
        "gpt-6.3-family",
        "requested-gpt-5",
        "route/gpt-5",
        "GPT-5",
    ] {
        let mut rules = entries();
        rules[0]["model"] = json!(model);
        assert_eq!(home.save(&Value::Null, rules), invalid);
    }
    for bad in [
        json!("01"),
        json!(""),
        json!("1.01"),
        json!("1e2"),
        json!(-1),
        json!("+2"),
        json!("1000000000000000000"),
        Value::Null,
    ] {
        let mut rules = entries();
        rules[0]["rates"]["input"] = bad;
        assert_eq!(home.save(&Value::Null, rules), invalid);
    }
    for field in ["cache", "write"] {
        let mut rules = entries();
        rules[0]["rates"].as_object_mut().unwrap().remove(field);
        assert_eq!(home.save(&Value::Null, rules), invalid);
    }
    assert_eq!(fs::read_dir(&home.0).unwrap().count(), 0);
}

#[test]
fn invalid_or_oversized_documents_are_never_overwritten_or_echoed() {
    let home = Home::new();
    let first = home.save(&Value::Null, entries());
    assert_eq!(first["status"], "ok");
    let file = home.file();
    let invalid = json!({"status":"invalid"});
    for bad in [
        b"PRIVATE: malformed file".to_vec(),
        br#"{"version":2,"entries":[]}"#.to_vec(),
        br#"{"version":1,"version":1,"entries":[]}"#.to_vec(),
        br#"{"version":1,"entries":[{"scope":"all","model":"private","rates":null}]}"#.to_vec(),
        vec![b'x'; 65537],
    ] {
        fs::write(&file, &bad).unwrap();
        assert_eq!(home.load(), invalid);
        assert_eq!(home.save(&first["revision"], entries()), invalid);
        assert_eq!(home.remove(&first["revision"]), invalid);
        assert_eq!(fs::read(&file).unwrap(), bad);
    }
}

#[test]
fn links_and_open_permissions_cannot_redirect_a_candidate_price_operation() {
    let unavailable = json!({"status":"unavailable"});
    let redirected = Home::new();
    let target = Home::new();
    symlink(&target.0, redirected.0.join("Library")).unwrap();
    assert_eq!(redirected.load(), unavailable);
    assert_eq!(redirected.save(&Value::Null, entries()), unavailable);
    assert_eq!(fs::read_dir(&target.0).unwrap().count(), 0);

    for mode in ["symlink", "hardlink", "file-mode", "directory-mode"] {
        let home = Home::new();
        let first = home.save(&Value::Null, entries());
        assert_eq!(first["status"], "ok");
        let file = home.file();
        let before = fs::read(&file).unwrap();
        let other = home.0.join("other");
        match mode {
            "symlink" => {
                fs::rename(&file, &other).unwrap();
                symlink(&other, &file).unwrap();
            }
            "hardlink" => fs::hard_link(&file, &other).unwrap(),
            "file-mode" => fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap(),
            _ => fs::set_permissions(file.parent().unwrap(), fs::Permissions::from_mode(0o755))
                .unwrap(),
        }
        assert_eq!(home.load(), unavailable);
        assert_eq!(home.save(&first["revision"], entries()), unavailable);
        assert_eq!(home.remove(&first["revision"]), unavailable);
        assert_eq!(fs::read(file).unwrap(), before);
    }
}
