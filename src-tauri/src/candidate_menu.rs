//! Process-local macOS status item. Only anonymous, committed aggregates
//! reach the menu. Only navigation actions bring the window forward.
use crate::{dashboard_ipc, window_lifecycle};
use serde::Deserialize;
use std::{
    cell::RefCell,
    ffi::CString,
    os::raw::c_char,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};

unsafe extern "C" {
    fn aum_status_install(selected: extern "C" fn(i32)) -> bool;
    fn aum_status_update(
        busy: bool,
        summary: *const c_char,
        detail: *const c_char,
        amount: *const c_char,
        exact: *const c_char,
        estimate: *const c_char,
    );
    fn aum_status_remove();
}

thread_local! {
    static ACTIVE: RefCell<Option<AppHandle>> = const { RefCell::new(None) };
}

// Ready and Exit are main-thread callbacks. AppKit sends menu actions on
// the same thread. Keep a handle only while the menu is installed.
pub fn install(app: &AppHandle) {
    if app.config().identifier != dashboard_ipc::CANDIDATE_IDENTIFIER {
        return;
    }
    // SAFETY: the function pointer has static lifetime and exactly matches AUMSelect.
    if unsafe { aum_status_install(selected) } {
        ACTIVE.with(|slot| slot.replace(Some(app.clone())));
    } else {
        eprintln!("菜单栏不可用，仍可在主窗口查看统计。");
    }
}

pub fn remove() {
    revoke_refresh();
    if ACTIVE.with(|slot| slot.take()).is_some() {
        // SAFETY: the callback is disconnected before AppKit releases the item.
        unsafe { aum_status_remove() };
    }
}

// Navigation never starts a read or discards a price editor.
const OVERVIEW: &str = r#"(() => {
    const main = document.getElementById('local-stats');
    if (!main) return;
    main.querySelector('#stats-preferences[open]')?.close();
    if (!main.querySelector('dialog[open]')) main.querySelector('#stats-home:enabled')?.click();
})()"#;
const SETTINGS: &str = r#"(() => {
    const main = document.getElementById('local-stats');
    if (main && !main.querySelector('dialog[open]')) main.querySelector('#stats-settings:enabled')?.click();
})()"#;

// The local page cannot opt into hidden reads by itself. A menu click
// grants exactly one short-lived batch, never a general visibility bypass.
// The AppKit callback and the IPC handler run on different threads.
#[derive(Default)]
struct RefreshGate {
    sequence: u32,
    pending: Option<(u32, Instant)>,
}

impl RefreshGate {
    fn issue(&mut self, now: Instant) -> Option<u32> {
        if self.pending.is_some_and(|(_, until)| now < until) {
            return None;
        }
        self.sequence = self.sequence.wrapping_add(1).max(1);
        self.pending = Some((self.sequence, now + Duration::from_secs(10)));
        Some(self.sequence)
    }

    fn claim(&mut self, ticket: u32, now: Instant) -> bool {
        self.pending
            .take_if(|(id, _)| *id == ticket)
            .is_some_and(|(_, until)| now < until)
    }
}

static REFRESH: Mutex<RefreshGate> = Mutex::new(RefreshGate {
    sequence: 0,
    pending: None,
});

pub(crate) fn claim_refresh(ticket: u32) -> bool {
    REFRESH
        .lock()
        .is_ok_and(|mut gate| gate.claim(ticket, Instant::now()))
}

pub(crate) fn revoke_refresh() {
    if let Ok(mut gate) = REFRESH.lock() {
        gate.pending = None;
    }
}

fn refresh(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let Some(ticket) = REFRESH
        .lock()
        .ok()
        .and_then(|mut gate| gate.issue(Instant::now()))
    else {
        return;
    };
    // WKWebView pauses animation frames when hidden. Dispatch directly,
    // synchronously acknowledging only an attached, idle dashboard.
    let script = format!(
        "!document.dispatchEvent(new CustomEvent('aum-menu-refresh', {{detail:{ticket}, cancelable:true}}))"
    );
    if window
        .eval_with_callback(script, move |ack| {
            if ack != "true" {
                claim_refresh(ticket);
            }
        })
        .is_err()
    {
        claim_refresh(ticket);
    }
}

extern "C" fn selected(action: i32) {
    // No Rust panic may unwind across an AppKit target/action callback.
    let _ = std::panic::catch_unwind(|| {
        let Some(app) = ACTIVE.with(|slot| slot.borrow().clone()) else {
            return;
        };
        match action {
            1 => window_lifecycle::restore(&app),
            2 | 3 => {
                window_lifecycle::restore(&app);
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.eval(if action == 2 { OVERVIEW } else { SETTINGS });
                }
            }
            6 => refresh(&app),
            4 => {
                revoke_refresh();
                // Invalidate both the JS batch and the active native read.
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.eval("document.dispatchEvent(new Event('aum-menu-cancel'))");
                }
                dashboard_ipc::cancel_all_reads(&app);
            }
            5 => {
                revoke_refresh();
                dashboard_ipc::cancel_all_reads(&app);
                app.exit(0);
            }
            _ => (),
        }
    });
}

fn grouped(value: u128) -> String {
    let digits = value.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

// Match TokenAmount.tsx. Divide before rounding to avoid overflowing u128,
// including when the last rounded 万 value carries over to 1 亿.
fn compact(value: u128) -> String {
    const WAN: u128 = 10_000;
    const YI: u128 = 100_000_000;
    if value < WAN {
        return grouped(value);
    }
    let (unit, suffix) = if value >= YI - WAN / 200 {
        (YI, '亿')
    } else {
        (WAN, '万')
    };
    let step = unit / 100;
    let rounded = value / step + u128::from(value % step >= step / 2);
    let whole = grouped(rounded / 100);
    match rounded % 100 {
        0 => format!("{whole}{suffix}"),
        n if n.is_multiple_of(10) => format!("{whole}.{}{suffix}", n / 10),
        n => format!("{whole}.{n:02}{suffix}"),
    }
}

struct MenuTitle {
    summary: String,
    amount: String,
    exact: String,
}

fn title(busy: bool, sources: u8, output: Option<&str>) -> Option<MenuTitle> {
    if sources > 3 {
        return None;
    }
    let prefix = if busy { "正在读取…  " } else { "" };
    if let Some(value) = output {
        if sources == 0 || value.len() > 39 {
            return None;
        }
        let n = value.parse::<u128>().ok()?;
        if n.to_string() != value {
            return None;
        }
        let amount = compact(n);
        return Some(MenuTitle {
            summary: format!("{prefix}{sources} 个来源 · 今日用量 {amount} Token"),
            amount,
            exact: format!("今日用量 {} Token", grouped(n)),
        });
    }
    let status = if sources == 0 {
        "尚无今日用量统计"
    } else {
        "已隐藏今日用量"
    };
    Some(MenuTitle {
        summary: format!("{prefix}{status}"),
        amount: String::new(),
        exact: String::new(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodexTiming {
    speed: String,
    timed: u64,
    records: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MenuDetail {
    cost: Option<String>,
    speed: Option<String>,
    priced: u64,
    timed: u64,
    records: u64,
    minute: u16,
    content: Option<CodexTiming>,
    estimate: Option<CodexTiming>,
}

impl CodexTiming {
    fn text(&self) -> Option<String> {
        let n = self.speed.parse::<u128>().ok()?;
        let value = if n == 0 {
            "<0.1".to_owned()
        } else {
            format!("{}.{}", n / 10, n % 10)
        };
        Some(format!("{value} tok/s（{}/{}）", self.timed, self.records))
    }
}

impl MenuDetail {
    pub(crate) fn valid(&self, sources: u8) -> bool {
        let valid_number = |value: &Option<String>, covered: u64| match value {
            None => covered == 0,
            Some(s) => {
                covered > 0
                    && covered <= self.records
                    && s.len() <= 39
                    && s.parse::<u128>().is_ok_and(|n| n.to_string() == *s)
            }
        };
        self.minute < 1440
            && (1..=3).contains(&sources)
            && self.records >= u64::from(sources)
            && self.records <= 3 * u64::from(u32::MAX)
            && valid_number(&self.cost, self.priced)
            && valid_number(&self.speed, self.timed)
            && self
                .content
                .as_ref()
                .zip(self.estimate.as_ref())
                .is_none_or(|(a, b)| a.records == b.records)
            && [self.content.as_ref(), self.estimate.as_ref()]
                .into_iter()
                .flatten()
                .all(|t| {
                    t.records <= self.records
                        && t.timed <= t.records
                        && t.timed > 0
                        && t.speed.len() <= 39
                        && t.speed
                            .parse::<u128>()
                            .is_ok_and(|n| n.to_string() == t.speed)
                })
    }

    fn estimate_text(&self) -> Option<String> {
        let timing = self.estimate.as_ref()?;
        Some(format!("Codex 响应估算 {}", timing.text()?))
    }

    fn text(&self) -> String {
        // Keep enough precision to round the aggregate once. Splitting the
        // quotient and remainder also works for values near u128::MAX.
        let cost = match self.cost.as_deref().and_then(|s| s.parse::<u128>().ok()) {
            None => "—".to_owned(),
            Some(1..=4_999_999_999) => "<$0.01".to_owned(),
            Some(value) => {
                const CENT: u128 = 10_000_000_000;
                let cents = value / CENT + u128::from(value % CENT >= CENT / 2);
                format!("${}.{:02}", cents / 100, cents % 100)
            }
        };
        let speed = match self.speed.as_deref().and_then(|s| s.parse::<u128>().ok()) {
            None => "—".to_owned(),
            Some(0) => "<0.1 tok/s".to_owned(),
            Some(value) => format!("{}.{} tok/s", value / 10, value % 10),
        };
        let coverage = |count| {
            if count < self.records {
                format!("（{count}/{}）", self.records)
            } else {
                String::new()
            }
        };
        let mut speeds = if (self.content.is_some() || self.estimate.is_some()) && self.timed == 0 {
            String::new()
        } else {
            format!(" · 平均生成 {speed}{}", coverage(self.timed))
        };
        if let Some(text) = self.content.as_ref().and_then(CodexTiming::text) {
            speeds.push_str(&format!(" · Codex 正文 {text}"));
        }
        format!(
            "参考费用 {cost}{}{speeds} · {:02}:{:02} UTC+8",
            coverage(self.priced),
            self.minute / 60,
            self.minute % 60
        )
    }
}

pub fn summary(
    app: &AppHandle,
    busy: bool,
    sources: u8,
    output: Option<&str>,
    detail: Option<&MenuDetail>,
) -> bool {
    let Some(label) = title(busy, sources, output) else {
        return false;
    };
    let (Ok(text), Ok(amount), Ok(exact)) = (
        CString::new(label.summary),
        CString::new(label.amount),
        CString::new(label.exact),
    ) else {
        return false;
    };
    let detail = detail.filter(|d| output.is_some() && d.valid(sources));
    let line = detail.and_then(|d| CString::new(d.text()).ok());
    let estimate = detail
        .and_then(MenuDetail::estimate_text)
        .and_then(|s| CString::new(s).ok());
    app.run_on_main_thread(move || {
        // SAFETY: AppKit copies this validated title synchronously. No pointers
        // into the IPC input survive this call, even if the menu has gone away.
        unsafe {
            aum_status_update(
                busy,
                text.as_ptr(),
                line.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                amount.as_ptr(),
                exact.as_ptr(),
                estimate.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            )
        };
    })
    .is_ok()
}

#[cfg(debug_assertions)]
pub fn verify_synthetic_summary(view: &tauri::Webview, phase: &str) -> bool {
    use std::sync::mpsc;
    if phase == "stats-menu-close" {
        // Ask the real CloseRequested handler to hide the window. Calling
        // hide directly here would miss a regression that destroys the view.
        return view.window().close().is_ok()
            && crate::wait_for_window_state(view, "document.hidden", false);
    }
    if phase == "stats-menu-restore" {
        // No test-driver presentation fallback while verifying this action.
        if view.run_on_main_thread(|| selected(1)).is_err() {
            return false;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if view.window().is_visible().unwrap_or(false)
                && view.window().is_focused().unwrap_or(false)
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        return false;
    }
    if phase == "stats-menu-refresh" {
        // Exercise the Objective-C action as well as Rust. While waiting for
        // the aggregate, don't wake WebKit with any driver-side JS probes.
        let (tx, rx) = mpsc::channel();
        if view
            .run_on_main_thread(move || {
                unsafe extern "C" {
                    fn aum_status_refresh() -> bool;
                }
                // SAFETY: the debug-only action is confined to AppKit's main thread.
                let _ = tx.send(unsafe { aum_status_refresh() });
            })
            .is_err()
            || !matches!(rx.recv_timeout(Duration::from_secs(1)), Ok(true))
        {
            return false;
        }
    }
    let (sources, amount) = match phase {
        "stats-menu-visible" | "stats-menu-refresh" => (3, Some("20320")),
        "stats-menu-hidden" => (3, None),
        "stats-menu-cleared" => (0, None),
        _ => return false,
    };
    let Some(title) = title(false, sources, amount) else {
        return false;
    };
    let has_detail = amount.is_some();
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if phase == "stats-menu-refresh"
            && (view.window().is_visible().unwrap_or(true)
                || view.window().is_focused().unwrap_or(true))
        {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let Ok(text) = CString::new(title.summary.as_str()) else {
            return false;
        };
        if view
            .run_on_main_thread(move || {
                unsafe extern "C" {
                    fn aum_status_matches(expected: *const c_char, has_detail: bool) -> bool;
                }
                // SAFETY: the string is copied synchronously on the AppKit thread.
                let _ = tx.send(unsafe { aum_status_matches(text.as_ptr(), has_detail) });
            })
            .is_err()
        {
            return false;
        }
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(true) => return true,
            Ok(false) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_menu_batch_per_click_and_no_delayed_replay() {
        let now = Instant::now();
        let mut gate = RefreshGate::default();
        assert!(!gate.claim(1, now));
        let ticket = gate.issue(now).unwrap();
        assert!(gate.issue(now).is_none());
        assert!(!gate.claim(0, now));
        assert!(gate.claim(ticket, now));
        assert!(!gate.claim(ticket, now));
        let old = gate.issue(now).unwrap();
        let later = now + Duration::from_secs(11);
        assert!(!gate.claim(old, later));
        let current = gate.issue(later).unwrap();
        assert!(!gate.claim(old, later));
        assert!(gate.claim(current, later));
    }

    #[test]
    fn estimate_speed_has_a_separate_validated_codex_line() {
        let mut detail = MenuDetail {
            cost: None,
            speed: None,
            priced: 0,
            timed: 0,
            records: 5,
            minute: 30,
            content: Some(CodexTiming {
                speed: "1200".into(),
                timed: 1,
                records: 3,
            }),
            estimate: Some(CodexTiming {
                speed: "2357".into(),
                timed: 2,
                records: 3,
            }),
        };
        assert!(detail.valid(3));
        assert_eq!(
            detail.estimate_text().as_deref(),
            Some("Codex 响应估算 235.7 tok/s（2/3）")
        );
        assert_eq!(
            detail.text(),
            "参考费用 —（0/5） · Codex 正文 120.0 tok/s（1/3） · 00:30 UTC+8"
        );
        detail.estimate.as_mut().unwrap().timed = 4;
        assert!(!detail.valid(3));
    }

    #[test]
    fn detail_shows_partial_coverage_rounding_unknown_and_privacy_safe_time() {
        let mut d = MenuDetail {
            cost: Some("4999999999".into()),
            speed: Some("981".into()),
            priced: 4,
            timed: 1,
            records: 5,
            minute: 603,
            content: None,
            estimate: None,
        };
        assert!(d.valid(3));
        assert!(!d.valid(4));
        assert_eq!(
            d.text(),
            "参考费用 <$0.01（4/5） · 平均生成 98.1 tok/s（1/5） · 10:03 UTC+8"
        );
        d.cost = Some("5000000000".into());
        d.speed = Some("0".into());
        assert!(d.text().contains("$0.01（4/5） · 平均生成 <0.1 tok/s"));
        d.cost = Some("0".into());
        d.priced = 5;
        d.speed = None;
        d.timed = 0;
        assert_eq!(d.text(), "参考费用 $0.00 · 平均生成 —（0/5） · 10:03 UTC+8");
        d.cost = Some(u128::MAX.to_string());
        assert!(
            d.text()
                .starts_with("参考费用 $340282366920938463463374607.43")
        );
    }

    #[test]
    fn menu_matches_dashboard_rounding_at_each_unit_boundary() {
        for (value, expected) in [
            (0, "0"),
            (9_999, "9,999"),
            (10_000, "1万"),
            (10_049, "1万"),
            (10_050, "1.01万"),
            (302_000, "30.2万"),
            (583_293, "58.33万"),
            (4_948_091, "494.81万"),
            (99_999_949, "9,999.99万"),
            (99_999_950, "1亿"),
            (100_000_000, "1亿"),
            (100_500_000, "1.01亿"),
            (185_907_338, "1.86亿"),
            (191_438_722, "1.91亿"),
            (9_007_199_254_740_993, "90,071,992.55亿"),
            (u128::MAX, "3,402,823,669,209,384,634,633,746,074,317.68亿"),
        ] {
            assert_eq!(compact(value), expected, "{value}");
        }
    }

    #[test]
    fn summary_separates_hidden_missing_zero_and_large_exact_totals() {
        for (sources, status) in [(0, "尚无今日用量统计"), (2, "已隐藏今日用量")] {
            let hidden = title(false, sources, None).unwrap();
            assert_eq!(hidden.summary, status);
            assert!(hidden.amount.is_empty() && hidden.exact.is_empty());
        }
        let zero = title(false, 3, Some("0")).unwrap();
        assert_eq!(zero.summary, "3 个来源 · 今日用量 0 Token");
        assert_eq!(zero.amount, "0");
        assert_eq!(zero.exact, "今日用量 0 Token");
        let large = title(true, 3, Some("9007199254740993")).unwrap();
        assert!(large.summary.starts_with("正在读取"));
        assert!(large.summary.contains("90,071,992.55亿 Token"));
        assert_eq!(large.amount, "90,071,992.55亿");
        assert_eq!(large.exact, "今日用量 9,007,199,254,740,993 Token");
        for bad in [
            "",
            "-1",
            "+1",
            "01",
            "1.5",
            "1\n",
            "local-path",
            "340282366920938463463374607431768211456",
        ] {
            assert!(title(false, 1, Some(bad)).is_none());
        }
        assert!(title(false, 0, Some("1")).is_none());
        assert!(title(false, 4, None).is_none());
    }
}
