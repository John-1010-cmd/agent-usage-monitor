//! Native, single-owner maintenance of the isolated Beta demo. Only a
//! single-use capability and bounded summaries cross the WebView boundary.
//! No caller-supplied paths, executable actions or login registrations.
mod bundles;
mod replay;

use super::{Error, LoginIntent, PriceEdit, Result, Session, Settings, Start, files, token};
use crate::{
    catalog::Catalog,
    ledger::{PreviewEpoch, backfill, maintenance as snapshots},
    sync::{Failure, Source},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TTL: Duration = Duration::from_secs(300);
const PREPARE: &str = "beta_prepare_maintenance";
const CANCEL: &str = "beta_cancel_maintenance";

fn supported_source(name: &str) -> bool {
    matches!(
        name,
        "kimi" | "codex" | "antigravity_app" | "antigravity_ide"
    )
}

fn allowed_model(model: &str) -> bool {
    model.len() <= 96
        && model
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'@' | b'+' | b'_' | b'-'))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    SavePrices { document: String },
    Backfill { source: String },
    Backup {},
    Restore {},
    Rebuild { source: String },
    Rollback {},
    Login { enabled: bool },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    token: String,
    authorize: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancellation {
    token: String,
}

enum Work {
    Prices(Box<PriceEdit>),
    Backfill(Option<backfill::Summary>),
    Backup,
    Restore(bundles::Selection),
    Rebuild(replay::Review),
    Rollback(bundles::Selection),
    Login(Settings, Settings),
}

impl Work {
    fn route(&self) -> (&'static str, &'static str) {
        match self {
            Self::Prices(_) => ("savePrices", "beta_save_prices"),
            Self::Backfill(_) => ("backfill", "beta_backfill"),
            Self::Backup => ("backup", "beta_backup"),
            Self::Restore(_) => ("restore", "beta_restore"),
            Self::Rebuild(_) => ("rebuild", "beta_rebuild"),
            Self::Rollback(_) => ("rollback", "beta_rollback"),
            Self::Login(..) => ("login", "beta_login_preference"),
        }
    }
}

#[derive(PartialEq, Eq)]
struct Seal {
    owner: u64,
    epoch: PreviewEpoch,
    prices: Option<String>,
}

impl Seal {
    fn read(session: &Session) -> Result<Self> {
        let store = session.store();
        let prices = files::read(&store.data_directory()?)?;
        Ok(Self {
            owner: store.instance_id(),
            epoch: snapshots::epoch(store.ledger()?)?,
            prices: prices.as_deref().map(snapshots::digest),
        })
    }
}

struct Progress {
    seal: Seal,
    source: Source,
    through: u64,
    horizon: u64,
}

struct Plan {
    token: String,
    work: Work,
    seal: Seal,
    created: Instant,
    wall: SystemTime,
}

impl Plan {
    fn expired(&self) -> bool {
        self.created.elapsed() >= TTL || !self.wall.elapsed().is_ok_and(|elapsed| elapsed < TTL)
    }
}

pub struct Service {
    root: PathBuf,
    base: Catalog,
    pending: Option<Plan>,
    progress: Option<Progress>,
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(Error::Backfill(Failure::Cancelled));
    }
    Ok(())
}

fn outcome(status: &str, summary: &str) -> Value {
    json!({"status":status,"summary":summary})
}
fn expired() -> Value {
    outcome("expired", "预览已失效，请重新预览。")
}

fn allowed(root: &Path) -> bool {
    let Some(project) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() else {
        return false;
    };
    if !root.starts_with(project)
        || root
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return false;
    }
    if root
        .ancestors()
        .skip(1)
        .any(|parent| parent.ends_with("target/tmp"))
    {
        return true;
    }
    root.ends_with("data/beta")
        && root.ancestors().nth(2).is_some_and(|home| {
            home.parent() == Some(project.join(".work").as_path())
                && home
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| name.strip_prefix("alpha-"))
                    .is_some_and(|id| {
                        !id.is_empty()
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                    })
        })
}

impl Service {
    pub fn new(root: &Path, base: &Catalog) -> Self {
        Self {
            root: root.to_owned(),
            base: base.clone(),
            pending: None,
            progress: None,
        }
    }

    pub fn pending(&self) -> bool {
        self.pending.as_ref().is_some_and(|plan| !plan.expired())
    }

    fn validate(&self, session: &Session) -> Result<()> {
        if session.root != self.root
            || !allowed(&self.root)
            || self.base.validated().map_err(|_| Error::Denied)? != session.base
        {
            return Err(Error::Denied);
        }
        session.store().ledger()?;
        Ok(())
    }

    pub fn handle(
        &mut self,
        session: &mut Option<Session>,
        command: &str,
        request: Value,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        if command == CANCEL {
            let request: Cancellation =
                serde_json::from_value(request).map_err(|_| Error::Denied)?;
            if self
                .pending
                .as_ref()
                .is_some_and(|p| p.token == request.token)
            {
                self.pending = None;
            }
            return Ok(Value::Null);
        }
        if command == PREPARE {
            self.pending = None;
            let request: Request = serde_json::from_value(request).map_err(|_| Error::Denied)?;
            let current = session.as_mut().ok_or(Error::Changed)?;
            self.validate(current)?;
            check_cancel(cancel)?;
            let seal = Seal::read(current)?;
            let (work, summary) = self.preview(current, request, &seal, cancel)?;
            if seal != Seal::read(current)? {
                return Err(Error::Changed);
            }
            check_cancel(cancel)?;
            let plan = Plan {
                work,
                seal,
                token: token(),
                created: Instant::now(),
                wall: SystemTime::now(),
            };
            let expires = plan
                .wall
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Error::Changed)?
                .checked_add(TTL)
                .ok_or(Error::Changed)?
                .as_millis();
            let expires = u64::try_from(expires).map_err(|_| Error::Changed)?;
            let response = json!({"token":plan.token,"kind":plan.work.route().0,"expiresAt":expires,"summary":summary});
            self.pending = Some(plan);
            return Ok(response);
        }
        let request: Confirmation = serde_json::from_value(request).map_err(|_| Error::Denied)?;
        if !request.authorize {
            return Err(Error::Denied);
        }
        let Some(plan) = self.pending.as_ref() else {
            return Ok(expired());
        };
        if plan.token != request.token {
            return Ok(expired());
        }
        if plan.work.route().1 != command {
            return Err(Error::Denied);
        }
        let plan = self.pending.take().ok_or(Error::Changed)?;
        if plan.expired() {
            return Ok(expired());
        }
        let Some(current) = session.as_ref() else {
            return Ok(expired());
        };
        if self.validate(current).is_err() || Seal::read(current).as_ref() != Ok(&plan.seal) {
            return Ok(expired());
        }
        let result = check_cancel(cancel).and_then(|_| self.apply(session, plan, cancel));
        Ok(match result {
            Ok(summary) => outcome("completed", &summary),
            Err(
                Error::Backfill(Failure::Cancelled)
                | Error::Store(snapshots::Error::Input(Failure::Cancelled)),
            ) => outcome("cancelled", "已取消本次操作，请重新预览。"),
            Err(Error::Changed | Error::Store(snapshots::Error::Changed)) => expired(),
            Err(Error::RefreshRequired) => {
                outcome("failed", "价格文件可能已保存，请重新加载并检查当前价格。")
            }
            Err(_) => outcome("failed", "维护未能完成，请检查当前状态并重新预览。"),
        })
    }

    fn preview(
        &self,
        session: &mut Session,
        request: Request,
        seal: &Seal,
        cancel: &AtomicBool,
    ) -> Result<(Work, String)> {
        match request {
            Request::SavePrices { document } => {
                let edit = session.prepare_prices(document.as_bytes())?;
                // The shared price parser also serves offline Claude and
                // legacy catalogs. Restrict the interactive editor here.
                if edit.next.entries.iter().any(|entry| {
                    entry.layer == crate::catalog::Layer::Manual
                        && (!supported_source(&entry.source) || !allowed_model(&entry.model))
                }) || edit
                    .next
                    .multipliers
                    .keys()
                    .any(|name| !supported_source(name))
                {
                    return Err(Error::Denied);
                }
                let summary = format!(
                    "保存本地价格，合并后共 {} 条规则。仅影响后续估价，历史金额保持不变。",
                    edit.entries()
                );
                Ok((Work::Prices(Box::new(edit)), summary))
            }
            Request::Login { enabled } => {
                let old = session.settings()?;
                let next = Settings {
                    login: if enabled {
                        LoginIntent::Enable
                    } else {
                        LoginIntent::Disable
                    },
                    ..old
                };
                let action = if enabled { "开启" } else { "关闭" };
                Ok((
                    Work::Login(old, next),
                    format!("仅在隔离偏好中记录{action}登录启动的意向，不更改系统设置。"),
                ))
            }
            Request::Backfill { source } => {
                let source = Source::ALL
                    .into_iter()
                    .find(|s| s.name() == source && supported_source(s.name()))
                    .ok_or(Error::Denied)?;
                let mut pass = session.backfill(source, backfill::MAX_PAGE_SIZE)?;
                if let Some(progress) = &self.progress
                    && progress.source == source
                    && progress.seal == *seal
                {
                    pass.resume(progress.through, progress.horizon)
                        .map_err(Error::Backfill)?;
                }
                let summary = pass
                    .preview(cancel)
                    .map_err(Error::Backfill)?
                    .map(|p| p.summary().clone());
                let label=summary.as_ref().map_or_else(||"当前来源没有可检查的记录。".to_owned(),|s|{
                    let amount=s.amount_usd.as_ref().map_or_else(||"没有新增估价".to_owned(),
                        |value|format!("新增估价 {value} 美元"));
                    format!("本页检查 {} 条，可补价 {} 条，{amount}。已冻结 {} 条，仍缺价格或计量 {} 条。",
                        s.reviewed,s.fillable,s.frozen,s.unresolved)
                });
                Ok((Work::Backfill(summary), label))
            }
            Request::Backup {} => {
                session.ready_store()?;
                Ok((
                    Work::Backup,
                    "将当前账本和价格保存到新的隔离备份，保留以前的备份。".into(),
                ))
            }
            Request::Restore {} => {
                session.ready_store()?;
                let selected = bundles::Selection::latest(session)?;
                let label = selected.summary("恢复最近一次手动备份");
                Ok((Work::Restore(selected), label))
            }
            Request::Rollback {} => {
                session.ready_store()?;
                let selected = bundles::Selection::rollback(session)?;
                let label = selected.summary("回退至上次切换前的备份");
                Ok((Work::Rollback(selected), label))
            }
            Request::Rebuild { source } => {
                if source != "codex" {
                    return Err(Error::Denied);
                }
                let review = replay::Review::new(session, cancel)?;
                let label = review.summary();
                Ok((Work::Rebuild(review), label))
            }
        }
    }

    fn apply(
        &mut self,
        session: &mut Option<Session>,
        plan: Plan,
        cancel: &AtomicBool,
    ) -> Result<String> {
        let current = session.as_mut().ok_or(Error::Changed)?;
        match &plan.work {
            Work::Prices(_) => {}
            Work::Login(old, next) => {
                current.save_settings(*old, *next)?;
                return Ok("已保存隔离演示偏好，未更改系统设置。".into());
            }
            Work::Backfill(summary) => {
                let Some(summary) = summary else {
                    return Ok("当前来源没有待检查记录。".into());
                };
                let mut pass = current.backfill(summary.source, backfill::MAX_PAGE_SIZE)?;
                pass.resume(summary.after, summary.horizon)
                    .map_err(Error::Backfill)?;
                let page = pass
                    .preview(cancel)
                    .map_err(Error::Backfill)?
                    .ok_or(Error::Changed)?;
                if page.summary() != summary || plan.expired() {
                    return Err(Error::Changed);
                }
                let result = page.confirm(cancel);
                drop(pass);
                let committed = result.is_ok();
                if committed || matches!(result, Err(Failure::Cancelled)) {
                    let through = if committed {
                        summary.through
                    } else {
                        summary.after
                    };
                    self.progress = if through < summary.horizon {
                        Seal::read(current).ok().map(|seal| Progress {
                            seal,
                            source: summary.source,
                            through,
                            horizon: summary.horizon,
                        })
                    } else {
                        None
                    };
                }
                let summary = result.map_err(Error::Backfill)?;
                let next = if summary.through < summary.horizon {
                    "再次预览可继续下一页。"
                } else {
                    "本轮已完成。"
                };
                return Ok(format!("本页已补价 {} 条。{next}", summary.fillable));
            }
            Work::Backup => return bundles::backup(current, cancel),
            Work::Restore(_) | Work::Rollback(_) | Work::Rebuild(_) => {
                let candidate = match &plan.work {
                    Work::Restore(selected) => Some(selected.restore(current)?),
                    Work::Rebuild(review) => Some(review.build(current, cancel)?),
                    Work::Rollback(selected) => {
                        selected.check_rollback(current)?;
                        None
                    }
                    _ => return Err(Error::Changed),
                };
                if plan.expired() || Seal::read(current)? != plan.seal {
                    return Err(Error::Changed);
                }
                check_cancel(cancel)?;
                let owned = session.take().ok_or(Error::Changed)?;
                self.progress = None;
                let switched = (|| {
                    let transition = match &candidate {
                        Some((path, _)) => owned.prepare_activation(path)?,
                        None => owned.prepare_rollback()?,
                    };
                    if let Some((_, expected)) = &candidate
                        && transition.candidate() != expected
                    {
                        return Err(Error::Changed);
                    }
                    if let Work::Rollback(selected) = &plan.work
                        && transition.candidate() != &selected.report
                    {
                        return Err(Error::Changed);
                    }
                    if let Work::Rebuild(review) = &plan.work {
                        review.recheck(&self.root)?
                    }
                    check_cancel(cancel)?;
                    if plan.expired() {
                        return Err(Error::Changed);
                    }
                    transition.confirm()
                })();
                match switched {
                    Ok(next) => *session = Some(next),
                    Err(error) => {
                        *session = Session::open(&self.root, Start::Existing, &self.base).ok();
                        return Err(error);
                    }
                }
                return Ok("账本已切换，旧账本及切换前备份均已保留。".into());
            }
        }
        let Work::Prices(edit) = plan.work else {
            return Err(Error::Changed);
        };
        current.save_prices(*edit)?;
        Ok("价格已保存并生效，历史金额保持不变。".into())
    }
}
