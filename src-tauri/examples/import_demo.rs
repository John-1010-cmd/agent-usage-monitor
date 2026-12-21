#[cfg(unix)]
mod demo {
    use agent_usage_monitor::{
        codex, kimi,
        ledger::Ledger,
        preview::{FilesPreview, ScanTotals, files, plan_import},
        sync::{SelectedFile, Source},
    };
    use std::{
        fs,
        io::{self, BufRead, Read, Write},
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        path::{Path, PathBuf},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    impl Scratch {
        fn create(batch: bool) -> Option<Self> {
            let work = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()?
                .join(".work");
            if work.canonicalize().ok()? != work {
                return None;
            }
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos();
            let root = work.join(format!("import-demo-{}-{nonce}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&root).ok()?;
            let dir = Self(root);
            let wire = include_str!("../tests/fixtures/ac1-01/wire.jsonl")
                .split_inclusive('\n')
                .nth(1)?;
            let rollout =
                include_str!("../tests/fixtures/ac1-01/rollout.jsonl").split_inclusive('\n');
            let mut response = [rollout.clone().next()?, rollout.clone().nth(2)?].concat();
            if batch {
                let filler = format!(
                    "{{\"type\":\"other\",\"padding\":\"{}\"}}\n",
                    "a".repeat(1024)
                );
                response.push_str(&filler.repeat(1024));
            }
            for (file, content) in [
                ("wire.jsonl", wire),
                ("live.jsonl", &response),
                ("archive.jsonl", &response),
                ("usage.sqlite3", ""),
            ] {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(dir.0.join(file))
                    .ok()?
                    .write_all(content.as_bytes())
                    .ok()?;
            }
            Some(dir)
        }
        fn preview<'a>(&self, ledger: &'a Ledger, batch: bool) -> Option<FilesPreview<'a>> {
            if !batch {
                return files(ledger, self.selection()).ok();
            }
            plan_import(ledger, self.selection(), |index, progress| {
                println!(
                    "第 {} 份已处理 {} 行，最终结果以复核为准",
                    index + 1,
                    progress.complete_lines
                );
                std::ops::ControlFlow::Continue(())
            })
            .ok()
        }
        fn selection(&self) -> Vec<SelectedFile<'_>> {
            let kimi = SelectedFile::kimi(
                kimi::WireInput {
                    sessions_root: &self.0,
                    relative_wire: Path::new("wire.jsonl"),
                    stream: "fixture-only",
                },
                |_, kind| {
                    (kind == kimi::Kind::StepEnd).then(|| {
                        kimi::Binding::Independent(kimi::Identity {
                            key: "fixture-a".into(),
                            session: "fixture".into(),
                            agent: None,
                            parent_agent: None,
                        })
                    })
                },
            );
            let codex = |name: &'static str| {
                SelectedFile::codex(
                    codex::Input {
                        root: &self.0,
                        relative_jsonl: Path::new(name),
                        stream: name,
                    },
                    |_| Some(codex::Binding::Response),
                )
            };
            vec![kimi, codex("live.jsonl"), codex("archive.jsonl")]
        }
    }
    fn counts(t: &ScanTotals) -> String {
        let tokens = t.known_tokens.map_or_else(|| "—".into(), |n| n.to_string());
        format!(
            "{} 条（已知 Token {tokens}，计量不完整 {}）",
            t.records, t.incomplete
        )
    }
    fn size(db: &Ledger) -> Option<usize> {
        Some(db.events_between(i64::MIN, i64::MAX).ok()?.len())
    }
    pub fn run() -> Option<()> {
        let batch = match std::env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
            [] => false,
            [flag] if flag == "--batch" => true,
            _ => return None,
        };
        let demo = Scratch::create(batch)?;
        let path = demo.0.join("usage.sqlite3");
        let db = Ledger::open(&path).ok()?;
        let plan = demo.preview(&db, batch)?;
        println!(
            "隔离合成演示 · 三份文件含一份归档副本 · 退出即清理\n预览时原账 {} 条",
            size(&db)?
        );
        for (name, source) in [("Kimi", Source::Kimi), ("Codex", Source::Codex)] {
            let t = plan.totals(source)?;
            println!(
                "{name}：新增 {}；补正 {} → {}；撤销 {}；待核 {}",
                counts(&t.added),
                counts(&t.corrected_before),
                counts(&t.corrected_after),
                counts(&t.removed),
                t.source_pending
            );
        }
        for (_, report) in plan.reports() {
            println!(
                "第 {} 份：完整行 {}，本轮隔离或缺口 {}，状态 {:?}",
                report.index + 1,
                report.confirmed_lines,
                report.flagged_lines,
                report.outcome
            );
        }
        println!("预览有效期 5 分钟。输入 IMPORT 确认写入本次临时账本，其他输入取消。");
        io::stdout().flush().ok()?;
        let mut answer = String::new();
        io::stdin().lock().take(32).read_line(&mut answer).ok()?;
        if !matches!(answer.as_str(), "IMPORT\n" | "IMPORT\r\n") {
            drop(plan);
            println!("已取消，原账 {} 条", size(&db)?);
            return Some(());
        }
        let result = match plan.confirm() {
            Ok(result) => result,
            Err(agent_usage_monitor::sync::Failure::PreviewExpired) => {
                println!(
                    "预览已过期，原账 {} 条。请重新运行演示生成新预览。",
                    size(&db)?
                );
                return Some(());
            }
            Err(_) => return None,
        };
        for (_, report) in result {
            println!("第 {} 份确认：{:?}", report.index + 1, report.outcome);
        }
        drop(db);
        let reopened = Ledger::open(&path).ok()?;
        let remaining = demo.preview(&reopened, batch)?.changes().len();
        println!(
            "重开后 {} 条，再次预览净变化 {}",
            size(&reopened)?,
            remaining
        );
        Some(())
    }
}
fn main() -> std::process::ExitCode {
    #[cfg(unix)]
    if demo::run().is_some() {
        return std::process::ExitCode::SUCCESS;
    }
    eprintln!("隔离演示未完成，请重新预览。");
    std::process::ExitCode::FAILURE
}
