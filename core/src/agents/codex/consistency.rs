//! The Codex account consistency boundary.
//!
//! One provider-scoped lock (a process mutex and a file lock beside the
//! account index) covers activation, import-and-activate, removal, the live
//! `auth.json` sync, quota commits and reset-card use. A quota read captures
//! its scope (account, identity, generation, start order) under the lock,
//! runs without it, and commits only if that scope still holds and no later
//! reading was kept. This ports Magpie's ordering rules
//! (`internal/provider/quota_refresh.go` `quotaReading`/`keepReading` and
//! `quota_last.go`, yetone/magpie@33dc51a): reads are ordered when they
//! start, a late answer never replaces a newer reading, and a failed read
//! keeps the last good one for the same account.

use std::fs::{self, OpenOptions};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use super::{Reading, accounts_root, read_index, secure_dir, sync_live, write_index};
use crate::context::Context;
use crate::error::{Error, Result};
use crate::util::now_millis;

static PROCESS: Mutex<()> = Mutex::new(());
static READS: AtomicU64 = AtomicU64::new(1);

pub(in crate::agents) struct Guard {
    _file: fs::File,
    _process: MutexGuard<'static, ()>,
}

pub(in crate::agents) fn lock(ctx: &Context) -> Result<Guard> {
    let process = PROCESS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = accounts_root(ctx);
    secure_dir(&root)?;
    let path = root.join(".lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| Error::path("open the Codex account lock", &path, error))?;
    file.lock()
        .map_err(|error| Error::path("lock the Codex accounts", &path, error))?;
    Ok(Guard {
        _file: file,
        _process: process,
    })
}

/// What a quota read is for, captured before it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::agents) struct Scope {
    pub account_id: String,
    pub identity: String,
    pub email: Option<String>,
    pub generation: u64,
    pub started_at: i64,
    pub seq: u64,
}

pub(in crate::agents) fn capture(ctx: &Context, lock: &Guard) -> Result<Option<Scope>> {
    sync_live(ctx, lock)?;
    let index = read_index(ctx)?;
    let Some(id) = index.active_account_id.clone() else {
        return Ok(None);
    };
    let Some(account) = index.accounts.iter().find(|account| account.id == id) else {
        return Ok(None);
    };
    Ok(Some(Scope {
        account_id: id,
        identity: account
            .identity
            .clone()
            .unwrap_or_else(|| account.fingerprint.clone()),
        email: account.email.clone(),
        generation: index.generation,
        started_at: now_millis(),
        seq: READS.fetch_add(1, Ordering::Relaxed),
    }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::agents) enum Commit {
    Applied,
    Superseded(&'static str),
}

pub(in crate::agents) fn commit(
    ctx: &Context,
    lock: &Guard,
    scope: &Scope,
    reading: Reading,
) -> Result<Commit> {
    // Adopt a rotation or a sign-in made outside Cabin before judging.
    sync_live(ctx, lock)?;
    let mut index = read_index(ctx)?;
    if index.generation != scope.generation
        || index.active_account_id.as_deref() != Some(scope.account_id.as_str())
    {
        return Ok(Commit::Superseded("the active account changed"));
    }
    let Some(account) = index
        .accounts
        .iter_mut()
        .find(|account| account.id == scope.account_id)
    else {
        return Ok(Commit::Superseded("the account was removed"));
    };
    if account.identity.as_deref().unwrap_or(&account.fingerprint) != scope.identity {
        return Ok(Commit::Superseded("the account's identity changed"));
    }
    if let (Some(answered), Some(expected)) = (reading.email.as_deref(), account.email.as_deref())
        && !answered.eq_ignore_ascii_case(expected)
    {
        return Ok(Commit::Superseded("Codex answered for another account"));
    }
    if account
        .quota_read
        .is_some_and(|kept| kept > (scope.started_at, scope.seq))
    {
        return Ok(Commit::Superseded("a newer reading was already kept"));
    }
    let mut quota = reading.quota;
    quota.account_id = Some(scope.account_id.clone());
    match (&quota.error, &account.quota) {
        // A transient failure keeps the last good reading for this account.
        (Some(error), Some(previous)) if previous.error.is_none() || previous.stale => {
            let error = error.clone();
            quota = previous.clone();
            quota.error = Some(error);
            quota.stale = true;
            quota.refreshed_at = now_millis();
        }
        (Some(_), _) => quota.observed_at = None,
        (None, _) => {
            quota.observed_at = Some(scope.started_at);
            quota.stale = false;
        }
    }
    if reading.plan.is_some() {
        account.plan_type = reading.plan;
    }
    if let Some(email) = reading.email {
        account.email = Some(email);
    }
    account.quota = Some(quota);
    account.quota_read = Some((scope.started_at, scope.seq));
    write_index(ctx, &index)?;
    Ok(Commit::Applied)
}

#[cfg(test)]
thread_local! {
    pub(in crate::agents) static FAIL_PUBLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A test seam between the native credential write and index publication.
pub(in crate::agents) fn before_publish() -> Result<()> {
    #[cfg(test)]
    if FAIL_PUBLISH.with(|fail| fail.replace(false)) {
        return Err(Error::Internal("injected failure before publishing the switch".into()));
    }
    Ok(())
}
