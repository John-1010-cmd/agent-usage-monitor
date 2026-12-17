use std::{path::PathBuf, sync::Mutex};

use crate::{
    dashboard::{Mode, ReadError, Reply, Request, SyncStatus, sample_ledger},
    ledger::Ledger,
};

pub struct DashboardData {
    local_ledger: PathBuf,
    sample: Mutex<Option<Result<Ledger, ReadError>>>,
}

impl DashboardData {
    pub fn new(local_ledger: PathBuf) -> Self {
        Self {
            local_ledger,
            sample: Mutex::new(None),
        }
    }

    pub fn read_sync_status(&self) -> Result<SyncStatus, ReadError> {
        let Some(ledger) = Ledger::open_dashboard_readonly(&self.local_ledger)? else {
            return Ok(SyncStatus::NotInitialized);
        };
        let last_success_ms = ledger
            .read_sync_times()
            .map_err(|_| ReadError::LedgerUnavailable)?;
        Ok(SyncStatus::Ready { last_success_ms })
    }

    pub fn read(&self, request: &Request) -> Result<Reply, ReadError> {
        if request.page == 0 || (request.page > 1 && request.snapshot.is_none()) {
            return Err(ReadError::InvalidRequest);
        }
        let data = match request.mode {
            Mode::Local => {
                let Some(ledger) = Ledger::open_dashboard_readonly(&self.local_ledger)? else {
                    return if request.snapshot.is_some() {
                        Err(ReadError::SnapshotExpired)
                    } else {
                        Ok(Reply::NotInitialized { mode: Mode::Local })
                    };
                };
                ledger.read_dashboard(request)?
            }
            Mode::Sample => self
                .sample
                .lock()
                .map_err(|_| ReadError::LedgerUnavailable)?
                .get_or_insert_with(sample_ledger)
                .as_ref()
                .map_err(|error| *error)?
                .read_dashboard(request)?,
        };
        Ok(Reply::Ready {
            mode: request.mode,
            data,
        })
    }
}
