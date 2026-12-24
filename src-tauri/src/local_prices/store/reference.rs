//! Isolated candidate preferences. Neither ledger prices nor logs are touched.
//! Loading an absent catalog never creates directories or a lock file.
use super::{CStr, Error, File, Path, REFERENCE, contents, open_at, verify_directory, write_at};
use crate::usage_breakdown::app_model_label;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    io,
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::PathBuf,
};

const DIR: &str =
    "Library/Application Support/io.github.john1010cmd.agentusagemonitor.candidate/Prices";
const CAP: u64 = 65536;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    version: u8,
    entries: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    scope: String,
    model: String,
    #[serde(deserialize_with = "required")]
    rates: Option<Rates>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rates {
    input: String,
    output: String,
    #[serde(deserialize_with = "required")]
    cache: Option<String>,
    #[serde(deserialize_with = "required")]
    write: Option<String>,
}
fn required<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(d)
}
#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Operation {
    Load {},
    Save {
        #[serde(deserialize_with = "required")]
        revision: Option<String>,
        entries: Vec<Entry>,
    },
    Remove {
        revision: String,
    },
}

fn valid(entries: &[Entry]) -> bool {
    let mut keys = BTreeSet::new();
    (1..=256).contains(&entries.len())
        && entries.iter().all(|e| {
            matches!(
                e.scope.as_str(),
                "all" | "codex" | "kimi" | "antigravity_app" | "antigravity_ide"
            ) && !e.model.ends_with("-family")
                && app_model_label(&e.model).as_ref() == Some(&e.model)
                && keys.insert((&e.scope, &e.model))
                && e.rates.as_ref().is_none_or(|r| {
                    [
                        Some(&r.input),
                        Some(&r.output),
                        r.cache.as_ref(),
                        r.write.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    .all(|n| {
                        n.len() <= 18 && n.parse::<u64>().is_ok_and(|value| value.to_string() == *n)
                    })
                })
        })
}

fn open_root(home: &Path, create: bool) -> Result<Option<(PathBuf, File)>, Error> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let mut parent = File::open("/").map_err(|_| Error::Io)?;
    let root = home.strip_prefix("/").map_err(|_| Error::Unsafe)?;
    if root.as_os_str().is_empty() {
        return Err(Error::Unsafe);
    }
    let descend = |dir: &File, name: &CStr| open_at(dir, name, libc::O_RDONLY | libc::O_DIRECTORY);
    for part in root.components() {
        let std::path::Component::Normal(name) = part else {
            return Err(Error::Unsafe);
        };
        let name = CString::new(name.as_bytes()).map_err(|_| Error::Unsafe)?;
        parent = descend(&parent, &name).map_err(|_| Error::Unsafe)?;
    }
    // SAFETY: process identifier query has no input.
    let me = unsafe { libc::geteuid() };
    if parent.metadata().map_err(|_| Error::Io)?.uid() != me {
        return Err(Error::Unsafe);
    }
    for part in DIR.split('/') {
        let name = CString::new(part).map_err(|_| Error::Unsafe)?;
        parent = match descend(&parent, &name) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                // SAFETY: fd is live, name is a single fixed component. Never
                // change permissions on a pre-existing directory.
                if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0
                    && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(Error::Io);
                }
                descend(&parent, &name).map_err(|_| Error::Unsafe)?
            }
            _ => return Err(Error::Unsafe),
        };
        let meta = parent.metadata().map_err(|_| Error::Io)?;
        if meta.uid() != me || meta.mode() & (if part == "Prices" { 0o077 } else { 0o022 }) != 0 {
            return Err(Error::Unsafe);
        }
    }
    Ok(Some((home.join(DIR), parent)))
}

fn revision(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(result, "{byte:02x}").expect("String writes cannot fail");
    }
    result
}
fn empty() -> Value {
    json!({"status":"ok","revision":null,"entries":[]})
}
fn apply(home: &Path, op: Operation) -> Result<Value, Error> {
    let expected = match &op {
        Operation::Load {} => None,
        Operation::Save { entries, revision } => {
            if !valid(entries) {
                return Err(Error::Invalid);
            }
            revision.as_deref()
        }
        Operation::Remove { revision } => Some(revision.as_str()),
    };
    if expected.is_some_and(|r| {
        r.len() != 64
            || !r
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
    }) {
        return Err(Error::Invalid);
    }
    let initial = matches!(op, Operation::Save { revision: None, .. });
    let Some((root, dir)) = open_root(home, initial)? else {
        return Ok(if expected.is_none() {
            empty()
        } else {
            json!({"status":"conflict"})
        });
    };
    // SAFETY: advisory lock on the pinned private directory, released with dir.
    // Serialize read/compare/replace across candidate processes without a sidecar.
    if unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(Error::Io);
    }
    let prior = contents(&dir, REFERENCE, CAP)?;
    let current = prior.as_deref().map(revision);
    let old = if let Some(bytes) = &prior {
        let doc = serde_json::from_slice::<Rules>(bytes).map_err(|_| Error::Invalid)?;
        if doc.version != 1
            || !valid(&doc.entries)
            || serde_json::to_vec(&doc).ok().as_ref() != Some(bytes)
        {
            return Err(Error::Invalid);
        }
        doc.entries
    } else {
        vec![]
    };
    verify_directory(&root, &dir)?;
    if matches!(op, Operation::Load {}) {
        return Ok(json!({"status":"ok","revision":current,"entries":old}));
    }
    if current.as_deref() != expected {
        return Ok(json!({"status":"conflict"}));
    }
    match op {
        Operation::Save { entries, .. } => {
            let doc = Rules {
                version: 1,
                entries,
            };
            let bytes = serde_json::to_vec(&doc).map_err(|_| Error::Invalid)?;
            if bytes.len() as u64 > CAP {
                return Err(Error::TooLarge);
            }
            if prior.as_ref() != Some(&bytes) {
                write_at(&root, &dir, REFERENCE, &bytes, Some(prior.as_deref()))?;
                verify_directory(&root, &dir)?;
            }
            Ok(json!({"status":"ok","revision":revision(&bytes),"entries":doc.entries}))
        }
        Operation::Remove { .. } => {
            if contents(&dir, REFERENCE, CAP)? != prior {
                return Ok(json!({"status":"conflict"}));
            }
            verify_directory(&root, &dir)?;
            // SAFETY: fixed, validated regular file under the locked directory.
            if unsafe { libc::unlinkat(dir.as_raw_fd(), REFERENCE.as_ptr(), 0) } != 0 {
                return Err(Error::Io);
            }
            dir.sync_all().map_err(|_| Error::Io)?;
            verify_directory(&root, &dir)?;
            Ok(empty())
        }
        Operation::Load {} => unreachable!(),
    }
}

/// Native-only entry point. Never accept a path from a webview.
pub fn candidate_prices(home: &Path, command: &str, request: Value) -> Value {
    let invalid = || json!({"status":"invalid"});
    if !request.is_object()
        || request
            .get("entries")
            .and_then(Value::as_array)
            .is_some_and(|e| e.len() > 256)
    {
        return invalid();
    }
    let Ok(op) = serde_json::from_value::<Operation>(request.clone()) else {
        return invalid();
    };
    if serde_json::to_value(&op).ok().as_ref() != Some(&request) {
        return invalid();
    }
    if !matches!(
        (command, &op),
        ("beta_status", Operation::Load {})
            | (
                "beta_save_prices",
                Operation::Save { .. } | Operation::Remove { .. }
            )
    ) {
        return invalid();
    }
    match apply(home, op) {
        Ok(reply) => reply,
        Err(Error::Invalid | Error::TooLarge) => invalid(),
        Err(_) => json!({"status":"unavailable"}),
    }
}

#[test]
fn replacing_the_locked_directory_cannot_redirect_or_publish_new_rules() {
    use std::{fs, os::unix::fs::DirBuilderExt};

    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/tmp");
    fs::create_dir_all(&base).unwrap();
    let home = base.join(format!("candidate-pinned-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
    let (root, dir) = open_root(&home, true).unwrap().unwrap();
    // SAFETY: dir is the same live candidate directory handle as in apply().
    assert_eq!(
        unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let prior = contents(&dir, REFERENCE, CAP).unwrap();
    assert!(prior.is_none());

    // A second directory with equally safe modes and an identical (empty)
    // revision must not become the destination of the first writer.
    let detached = home.join("detached");
    fs::rename(&root, &detached).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let publish = || write_at(&root, &dir, REFERENCE, b"fixture", Some(prior.as_deref()));
    assert_eq!(publish(), Err(Error::Unsafe));
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&detached).unwrap().count(), 0);

    fs::remove_dir(&root).unwrap();
    fs::rename(&detached, &root).unwrap();
    publish().unwrap();
    assert_eq!(contents(&dir, REFERENCE, CAP).unwrap().unwrap(), b"fixture");
    fs::remove_dir_all(home).unwrap();
}
