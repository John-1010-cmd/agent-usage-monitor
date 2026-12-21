//! Native login-item planning. No WebView command or startup routine calls
//! this module. Settings are preferences, never standing permission.
use super::{Error, LoginAction, LoginState, Result, Session, Settings};
use std::time::{Duration, Instant, SystemTime};

pub trait LoginService {
    fn status(&self) -> LoginState;
    fn set_enabled(&self, enabled: bool) -> Result<LoginState>;
}

/// Borrow one concrete service. Only the reviewed state transition can be
/// confirmed. Reopen the plan after an OS change or owner change.
pub struct LoginChange<'a, S> {
    service: &'a S,
    owner: u64,
    requested: Settings,
    before: LoginState,
    created: Instant,
    wall: SystemTime,
}
impl Session {
    pub fn prepare_login<'a, S: LoginService>(&self, service: &'a S) -> Result<LoginChange<'a, S>> {
        let requested = self.settings()?;
        Ok(LoginChange {
            service,
            owner: self.store.instance_id(),
            requested,
            before: service.status(),
            created: Instant::now(),
            wall: SystemTime::now(),
        })
    }
}
impl<S: LoginService> LoginChange<'_, S> {
    pub fn action(&self) -> LoginAction {
        self.requested.login_action(self.before)
    }
    pub fn confirm(self, session: &mut Session) -> Result<LoginState> {
        let limit = Duration::from_secs(300);
        if self.owner != session.store.instance_id()
            || session.settings()? != self.requested
            || self.before != self.service.status()
            || self.created.elapsed() >= limit
            || self.wall.elapsed().map_or(true, |d| d >= limit)
        {
            return Err(Error::Changed);
        }
        match self.action() {
            LoginAction::RequestEnable => self.service.set_enabled(true),
            LoginAction::RequestDisable => self.service.set_enabled(false),
            _ => Ok(self.before),
        }
    }
}

#[cfg(target_os = "macos")]
pub struct MainApp;

#[cfg(target_os = "macos")]
impl MainApp {
    fn call(operation: i32) -> Result<LoginState> {
        unsafe extern "C" {
            fn aum_login_item(operation: i32) -> i32;
        }
        // SAFETY: scalar-only synchronous call to our bundled Objective-C
        // wrapper, which validates the main application's ID and OS version.
        match unsafe { aum_login_item(operation) } {
            0 => Ok(LoginState::Unavailable),
            1 => Ok(LoginState::Disabled),
            2 => Ok(LoginState::Enabled),
            3 => Ok(LoginState::RequiresApproval),
            _ => Err(Error::SystemSetting),
        }
    }
}
#[cfg(target_os = "macos")]
impl LoginService for MainApp {
    fn status(&self) -> LoginState {
        Self::call(0).unwrap_or(LoginState::Unavailable)
    }
    fn set_enabled(&self, enabled: bool) -> Result<LoginState> {
        Self::call(if enabled { 1 } else { 2 })
    }
}
