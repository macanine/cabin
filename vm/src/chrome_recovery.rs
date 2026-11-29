//! Crash-recoverable, failure-atomic Chrome installation and repair.
//!
//! # Transaction boundary
//!
//! A Chrome transaction covers everything installation changes: the guest
//! disk (apt/dpkg packages, systemd units, the Sway session, the managed
//! browser profile and its policies), the EFI variable store, and the host
//! provisioning records (`instance.json`, the desktop and browser markers,
//! and the `desktop` and `browser` step states). Package changes cannot be
//! reversed precisely, so the guest work runs on a *staged disk*: a qcow2
//! overlay whose backing file is the stopped, read-only committed image.
//! User workspaces and data on the committed image are never written while
//! the candidate exists. A rollback deletes the overlay and restores the host
//! records. A commit merges the verified overlay into `disk.qcow2` in place
//! (`qemu-img commit -d`), so it writes only the clusters Chrome changed and
//! needs no second copy of the disk; the image stays standalone.
//!
//! # Durable commit point
//!
//! Recording the `committing` phase is the commit. Before it, every recovery
//! rolls back. After it, every recovery rolls forward: it repeats the merge
//! (the overlay is kept until the merge is checked, and rewriting the same
//! clusters is idempotent), then publishes the staged host records and EFI
//! variables. The journal and its copies are
//! written and synced before the first mutation, are tied to the machine's
//! identity, and every recovery step can be repeated, including a recovery
//! that was itself interrupted. The journal is deleted only after the
//! committed or restored state has been checked.
//!
//! `chrome-transaction.json` in the instance directory belongs to older
//! versions that used internal qcow2 snapshots (`chrome_feature::
//! legacy_transaction_path`). It has nothing to recover and is not this format.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{Config, StagedBoot};
use crate::util::{atomic_write_bytes, message, now_millis, read_json, sha256_bytes};
use crate::{Error, Result};

/// Identifies this journal format; older or unknown files are not replayed.
pub const FORMAT: &str = "cabin.chrome-recovery/1";
const DIR: &str = "chrome-recovery";
const JOURNAL: &str = "journal.json";
const CANDIDATE: &str = "candidate.qcow2";
const CANDIDATE_EFI: &str = "candidate-efi.fd";
const GIB: u64 = 1024 * 1024 * 1024;
/// Room for the candidate overlay to grow (desktop packages, Chrome, apt cache).
/// The commit merges the overlay in place, so this is the only extra space.
pub const STAGE_HEADROOM: u64 = 4 * GIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Install,
    Repair,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Journal and host record copies are durable; nothing has changed yet.
    Prepared,
    /// The baseline is read-only and the candidate overlay exists.
    Staged,
    /// Guest work has started on the candidate.
    Mutating,
    /// Package, profile, desktop session, viewer and browser runtime passed.
    Verified,
    /// The candidate is stopped and synced, and there is room to merge it.
    Ready,
    /// The commit point. The overlay is merging into `disk.qcow2`; the
    /// merge rewrites the same clusters each time, so it can be repeated.
    Committing,
    /// The merge finished and was checked; host records still need publishing.
    Committed,
    /// A rollback has started.
    RollingBack,
    /// The baseline and host records are back; cleanup remains.
    RolledBack,
}

/// What the file system says about a disk image without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskIdentity {
    pub len: u64,
    pub modified_ms: i64,
    pub virtual_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    /// Relative to the data home, using `/`.
    pub path: String,
    /// SHA-256 of the file before the transaction; `None` if it was absent.
    pub before: Option<String>,
    /// SHA-256 of the staged replacement, once known.
    pub after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    pub format: String,
    pub id: String,
    pub kind: Kind,
    pub phase: Phase,
    /// Instance name and `instance.json` creation time at preparation.
    pub machine: String,
    pub machine_created_at: Option<i64>,
    pub was_running: bool,
    pub baseline: Option<DiskIdentity>,
    pub baseline_efi: Option<String>,
    pub candidate_efi: Option<String>,
    pub records: Vec<Record>,
    pub started_at: i64,
    pub updated_at: i64,
    pub error: Option<String>,
}

/// Shown on the Chrome page while a journal exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub kind: Kind,
    pub phase: Phase,
    pub started_at: i64,
    pub updated_at: i64,
    pub error: Option<String>,
    /// Whether the next recovery rolls forward (the new disk is committed).
    pub committed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Clean,
    RolledBack(Kind),
    Committed(Kind),
}

/// Stops on the way through a transaction where tests can inject a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultPoint {
    AfterGuestMutation,
    AfterVerification,
    BetweenPublication,
    BeforeCommit,
    AfterCommit,
    DuringCleanup,
    DuringRollback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// An ordinary error: the in-process failure handler runs.
    Fail,
    /// An abrupt exit: nothing else runs; the journal is left as it is.
    Crash,
}

static FAULT: Mutex<Option<(FaultPoint, FaultKind)>> = Mutex::new(None);

/// Arm one failure for the next time the transaction reaches `point`.
#[doc(hidden)]
pub fn inject_fault(fault: Option<(FaultPoint, FaultKind)>) {
    *FAULT.lock().unwrap_or_else(|p| p.into_inner()) = fault;
}

fn fault_from_env() -> Option<(FaultPoint, FaultKind)> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let value = std::env::var("CABIN_CHROME_FAULT").ok()?;
    let (point, kind) = value.split_once(':').unwrap_or((value.as_str(), "fail"));
    let point = match point {
        "after-guest-mutation" => FaultPoint::AfterGuestMutation,
        "after-verification" => FaultPoint::AfterVerification,
        "between-publication" => FaultPoint::BetweenPublication,
        "before-commit" => FaultPoint::BeforeCommit,
        "after-commit" => FaultPoint::AfterCommit,
        "during-cleanup" => FaultPoint::DuringCleanup,
        "during-rollback" => FaultPoint::DuringRollback,
        _ => return None,
    };
    let kind = if kind == "crash" {
        FaultKind::Crash
    } else {
        FaultKind::Fail
    };
    Some((point, kind))
}

/// Raised by an injected `Crash`; the caller must not run any cleanup.
pub const CRASH: &str = "simulated abrupt exit during the Chrome transaction";

fn fault(point: FaultPoint) -> Result<()> {
    let armed = {
        let mut guard = FAULT.lock().unwrap_or_else(|p| p.into_inner());
        match *guard {
            Some((at, kind)) if at == point => {
                *guard = None;
                Some(kind)
            }
            _ => None,
        }
    }
    .or_else(|| {
        fault_from_env()
            .filter(|(at, _)| *at == point)
            .map(|(_, kind)| kind)
    });
    match armed {
        Some(FaultKind::Crash) => Err(Error::Message(CRASH.into())),
        Some(FaultKind::Fail) => message(format!("injected failure at {point:?}")),
        None => Ok(()),
    }
}

pub fn is_crash(error: &Error) -> bool {
    matches!(error, Error::Message(text) if text == CRASH)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub virtual_size: u64,
    pub actual_size: u64,
    pub standalone: bool,
    pub snapshots: usize,
}

/// The disk, process and guest operations a transaction needs. Production
/// uses QEMU and SSH (`chrome_feature::QemuPlatform`); tests use a fake.
pub trait Platform {
    fn alive(&self, cfg: &Config) -> bool;
    fn stop(&mut self, cfg: &Config) -> Result<()>;
    fn image_info(&self, cfg: &Config, path: &Path) -> Result<ImageInfo>;
    /// Create `overlay` over `base` (both in `dir`) without writing `base`.
    fn create_overlay(&self, cfg: &Config, dir: &Path, base: &str, overlay: &str) -> Result<()>;
    /// Merge `overlay` (in `dir`) into its backing file and leave the overlay
    /// unchanged, so an interrupted merge can be run again from the start.
    fn merge(&self, cfg: &Config, dir: &Path, overlay: &str) -> Result<()>;
    fn free_bytes(&self, dir: &Path) -> u64;
    /// Boot the staged candidate and perform every guest change. Returns the
    /// configuration to commit (with the guest's locale and time zone).
    fn mutate(&mut self, staged: &Config) -> Result<Config>;
    /// Package, effective profile, desktop session, viewer and runtime probe.
    /// Returns the host records to publish, as (path, bytes).
    fn verify(&mut self, staged: &Config) -> Result<Vec<(PathBuf, Vec<u8>)>>;
    fn log(&self, text: &str);
}

pub fn dir(cfg: &Config) -> PathBuf {
    cfg.instance_dir().join(DIR)
}

fn journal_path(cfg: &Config) -> PathBuf {
    dir(cfg).join(JOURNAL)
}

fn baseline_copy(cfg: &Config, index: usize) -> PathBuf {
    dir(cfg).join("baseline").join(format!("{index}.bin"))
}

fn staged_copy(cfg: &Config, index: usize) -> PathBuf {
    dir(cfg).join("next").join(format!("{index}.bin"))
}

/// The host records a Chrome transaction may change.
pub fn record_paths(cfg: &Config) -> Vec<PathBuf> {
    vec![
        cfg.instance_meta_path(),
        cfg.desktop_marker_path(),
        cfg.browser_marker_path(),
        crate::journal::state_path(&cfg.home, &cfg.name, "desktop"),
        crate::journal::state_path(&cfg.home, &cfg.name, "browser"),
    ]
}

fn relative(cfg: &Config, path: &Path) -> Result<String> {
    let rel = path.strip_prefix(&cfg.home).map_err(|_| {
        Error::Message(format!(
            "{} is outside the machine data directory",
            path.display()
        ))
    })?;
    let parts: Vec<String> = rel
        .components()
        .map(|part| match part {
            std::path::Component::Normal(name) => Ok(name.to_string_lossy().into_owned()),
            _ => message("Chrome recovery records must stay inside the data directory"),
        })
        .collect::<Result<_>>()?;
    Ok(parts.join("/"))
}

fn absolute(cfg: &Config, rel: &str) -> Result<PathBuf> {
    let mut path = cfg.home.clone();
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            return message("The Chrome recovery journal names an unsafe path");
        }
        path.push(part);
    }
    Ok(path)
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn sync_dir(path: &Path) {
    if let Ok(directory) = fs::File::open(path) {
        let _ = directory.sync_all();
    }
}

fn sync_file(path: &Path) -> Result<()> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?
        .sync_all()?;
    Ok(())
}

fn machine_created_at(cfg: &Config) -> Option<i64> {
    read_json(&cfg.instance_meta_path()).and_then(|meta| {
        meta.get("created_at")
            .and_then(crate::util::timestamp_millis)
    })
}

fn modified_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| i64::try_from(age.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn identity(platform: &dyn Platform, cfg: &Config, path: &Path) -> Result<DiskIdentity> {
    let meta = fs::metadata(path)?;
    let info = platform.image_info(cfg, path)?;
    if !info.standalone {
        return message(format!(
            "{} is not a standalone qcow2 image",
            path.display()
        ));
    }
    Ok(DiskIdentity {
        len: meta.len(),
        modified_ms: modified_ms(&meta),
        virtual_size: info.virtual_size,
    })
}

/// Unix permissions guard the baseline while an overlay depends on it, so
/// a boot that bypassed reconciliation could not open it for writing.
fn set_writable(path: &Path, writable: bool) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    crate::util::chmod(path, if writable { 0o600 } else { 0o400 })?;
    #[cfg(not(unix))]
    {
        let mut perms = fs::metadata(path)?.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(!writable);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

pub fn load(cfg: &Config) -> Result<Option<Journal>> {
    let path = journal_path(cfg);
    let Some(bytes) = read_optional(&path)? else {
        return Ok(None);
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        Error::Message(format!(
            "The Chrome recovery journal at {} is unreadable: {error}",
            path.display()
        ))
    })?;
    if value.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return message(format!(
            "The Chrome recovery journal at {} has an unknown format",
            path.display()
        ));
    }
    Ok(Some(serde_json::from_value(value)?))
}

fn save(cfg: &Config, journal: &mut Journal) -> Result<()> {
    journal.updated_at = now_millis();
    let bytes = serde_json::to_vec_pretty(journal)?;
    atomic_write_bytes(&journal_path(cfg), &bytes, 0o600)?;
    sync_dir(&dir(cfg));
    Ok(())
}

fn advance(cfg: &Config, journal: &mut Journal, phase: Phase) -> Result<()> {
    journal.phase = phase;
    save(cfg, journal)
}

pub fn status(cfg: &Config) -> Result<Option<Status>> {
    Ok(load(cfg)?.map(|journal| Status {
        committed: committed(cfg, &journal),
        kind: journal.kind,
        phase: journal.phase,
        started_at: journal.started_at,
        updated_at: journal.updated_at,
        error: journal.error,
    }))
}

pub fn pending(cfg: &Config) -> bool {
    journal_path(cfg).exists()
}

/// Past the commit point, recovery always rolls forward.
fn committed(_cfg: &Config, journal: &Journal) -> bool {
    matches!(journal.phase, Phase::Committing | Phase::Committed)
}

// ------------------------------------------------------------------ run

/// Run one transaction. `old` is the committed configuration and `next` the
/// one to install. The caller holds the machine operation lock.
pub fn run(
    platform: &mut dyn Platform,
    old: &Config,
    next: &Config,
    kind: Kind,
) -> Result<Outcome> {
    reconcile(platform, old)?;
    preflight(platform, old)?;
    let was_running = platform.alive(old);
    let mut journal = prepare(old, kind, was_running)?;
    platform.log(&format!(
        "Chrome {} transaction {} prepared",
        match kind {
            Kind::Install => "install",
            Kind::Repair => "repair",
        },
        journal.id
    ));
    match transact(platform, old, next, &mut journal) {
        Ok(()) => Ok(Outcome::Committed(kind)),
        Err(error) if is_crash(&error) => Err(error),
        Err(error) => {
            platform.log(&format!("Chrome transaction failed: {error}"));
            if let Ok(Some(mut current)) = load(old) {
                current.error = Some(error.to_string());
                let _ = save(old, &mut current);
            }
            match reconcile(platform, old) {
                Ok(Outcome::Committed(kind)) => Ok(Outcome::Committed(kind)),
                Ok(_) => Err(Error::Message(format!(
                    "{error}. The previous machine state was restored."
                ))),
                Err(recovery) if is_crash(&recovery) => Err(recovery),
                Err(recovery) => Err(Error::Message(format!(
                    "{error}. Restoring the previous machine state also failed: {recovery}. Retry recovery from the Chrome page."
                ))),
            }
        }
    }
}

fn preflight(platform: &dyn Platform, cfg: &Config) -> Result<()> {
    if !cfg.disk_path().is_file() {
        return message("The machine disk is missing; repair the machine installation first");
    }
    if !cfg.efi_vars_path().is_file() {
        return message("The machine's EFI variables are missing; repair the machine first");
    }
    let info = platform.image_info(cfg, &cfg.disk_path())?;
    if !info.standalone {
        return message("Chrome setup requires Cabin's standalone qcow2 disk");
    }
    let needed = STAGE_HEADROOM.saturating_add(crate::readiness::IMAGE_HEADROOM_GB * GIB);
    let free = platform.free_bytes(&cfg.instance_dir());
    if free < needed {
        return message(format!(
            "Chrome setup needs {} of free host disk space for its staged changes ({} available)",
            crate::util::format_bytes(Some(needed)),
            crate::util::format_bytes(Some(free))
        ));
    }
    Ok(())
}

fn prepare(cfg: &Config, kind: Kind, was_running: bool) -> Result<Journal> {
    let root = dir(cfg);
    crate::util::remove_path(&root)?;
    crate::util::ensure_dir(&root.join("baseline"))?;
    crate::util::ensure_dir(&root.join("next"))?;
    let mut records = Vec::new();
    for (index, path) in record_paths(cfg).iter().enumerate() {
        let before = read_optional(path)?;
        if let Some(bytes) = &before {
            atomic_write_bytes(&baseline_copy(cfg, index), bytes, 0o600)?;
        }
        records.push(Record {
            path: relative(cfg, path)?,
            before: before.as_deref().map(sha256_bytes),
            after: None,
        });
    }
    let efi = fs::read(cfg.efi_vars_path())?;
    atomic_write_bytes(&root.join("baseline").join("efi-vars.fd"), &efi, 0o600)?;
    sync_dir(&root.join("baseline"));
    let mut id = [0u8; 8];
    crate::util::random_bytes(&mut id)?;
    let now = now_millis();
    let mut journal = Journal {
        format: FORMAT.into(),
        id: id.iter().map(|byte| format!("{byte:02x}")).collect(),
        kind,
        phase: Phase::Prepared,
        machine: cfg.name.clone(),
        machine_created_at: machine_created_at(cfg),
        was_running,
        baseline: None,
        baseline_efi: Some(sha256_bytes(&efi)),
        candidate_efi: None,
        records,
        started_at: now,
        updated_at: now,
        error: None,
    };
    save(cfg, &mut journal)?;
    sync_dir(&cfg.instance_dir());
    Ok(journal)
}

fn transact(
    platform: &mut dyn Platform,
    old: &Config,
    next: &Config,
    journal: &mut Journal,
) -> Result<()> {
    let root = dir(old);
    // A stable baseline needs a stopped machine: QEMU caches writes.
    platform.stop(old)?;
    let disk = old.disk_path();
    let info = platform.image_info(old, &disk)?;
    if info.snapshots > 0 {
        return message(
            "The machine disk still has legacy snapshots; stop the machine normally first",
        );
    }
    journal.baseline = Some(identity(platform, old, &disk)?);
    save(old, journal)?;
    set_writable(&disk, false)?;
    remove_file(&root.join(CANDIDATE))?;
    platform.create_overlay(old, &root, "../disk.qcow2", CANDIDATE)?;
    fs::copy(old.efi_vars_path(), root.join(CANDIDATE_EFI))?;
    sync_file(&root.join(CANDIDATE))?;
    sync_file(&root.join(CANDIDATE_EFI))?;
    sync_dir(&root);
    advance(old, journal, Phase::Staged)?;

    let mut staged = next.clone();
    staged.staged_boot = Some(StagedBoot {
        disk: root.join(CANDIDATE),
        efi_vars: root.join(CANDIDATE_EFI),
    });
    advance(old, journal, Phase::Mutating)?;
    let mutated = platform.mutate(&staged)?;
    fault(FaultPoint::AfterGuestMutation)?;
    let mut staged = mutated;
    staged.staged_boot = Some(StagedBoot {
        disk: root.join(CANDIDATE),
        efi_vars: root.join(CANDIDATE_EFI),
    });
    let records = platform.verify(&staged)?;
    stage_records(old, journal, &records)?;
    advance(old, journal, Phase::Verified)?;
    fault(FaultPoint::AfterVerification)?;

    platform.stop(&staged)?;
    let overlay = platform.image_info(old, &root.join(CANDIDATE))?;
    // Merging writes only the overlay's clusters into the committed image.
    let needed = overlay
        .actual_size
        .saturating_add(crate::readiness::IMAGE_HEADROOM_GB * GIB);
    let free = platform.free_bytes(&root);
    if free < needed {
        return message(format!(
            "Not enough free host disk space to commit Chrome ({} needed, {} available)",
            crate::util::format_bytes(Some(needed)),
            crate::util::format_bytes(Some(free))
        ));
    }
    sync_file(&root.join(CANDIDATE))?;
    journal.candidate_efi = Some(sha256_bytes(&fs::read(root.join(CANDIDATE_EFI))?));
    advance(old, journal, Phase::Ready)?;

    fault(FaultPoint::BeforeCommit)?;
    set_writable(&disk, true)?;
    // The durable commit point: from here every recovery rolls forward.
    advance(old, journal, Phase::Committing)?;
    fault(FaultPoint::AfterCommit)?;
    roll_forward(platform, old, journal)
}

fn stage_records(
    cfg: &Config,
    journal: &mut Journal,
    records: &[(PathBuf, Vec<u8>)],
) -> Result<()> {
    let paths = record_paths(cfg);
    for (path, bytes) in records {
        let index = paths
            .iter()
            .position(|known| known == path)
            .ok_or_else(|| {
                Error::Message(format!(
                    "{} is not a Chrome transaction record",
                    path.display()
                ))
            })?;
        atomic_write_bytes(&staged_copy(cfg, index), bytes, 0o600)?;
        journal.records[index].after = Some(sha256_bytes(bytes));
    }
    sync_dir(&dir(cfg).join("next"));
    save(cfg, journal)
}

// ------------------------------------------------------------- recovery

/// Finish or undo a pending transaction. Safe to call at any time under
/// the machine operation lock, any number of times.
pub fn reconcile(platform: &mut dyn Platform, cfg: &Config) -> Result<Outcome> {
    let Some(mut journal) = load(cfg)? else {
        // A crash between creating the directory and its journal leaves
        // nothing that refers to the disk.
        let root = dir(cfg);
        if root.exists() && !root.join(CANDIDATE).exists() {
            crate::util::remove_path(&root)?;
        }
        return Ok(Outcome::Clean);
    };
    let result = (|| {
        if journal.machine != cfg.name
            || (journal.machine_created_at.is_some()
                && machine_created_at(cfg).is_some()
                && journal.machine_created_at != machine_created_at(cfg)
                && journal.phase < Phase::Committing)
        {
            platform.log("Discarding a Chrome journal that belongs to a replaced machine");
            set_writable(&cfg.disk_path(), true)?;
            cleanup(cfg)?;
            return Ok(Outcome::Clean);
        }
        if platform.alive(cfg) {
            platform.log("Stopping the machine to finish Chrome recovery");
            platform.stop(cfg)?;
        }
        if committed(cfg, &journal) {
            roll_forward(platform, cfg, &mut journal)?;
            Ok(Outcome::Committed(journal.kind))
        } else {
            roll_back(platform, cfg, &mut journal)?;
            Ok(Outcome::RolledBack(journal.kind))
        }
    })();
    if let Err(error) = &result
        && !is_crash(error)
        && let Ok(Some(mut current)) = load(cfg)
    {
        current.error = Some(format!("Recovery failed: {error}"));
        let _ = save(cfg, &mut current);
    }
    result
}

fn roll_back(platform: &mut dyn Platform, cfg: &Config, journal: &mut Journal) -> Result<()> {
    let root = dir(cfg);
    if journal.phase != Phase::RolledBack {
        if journal.phase != Phase::RollingBack {
            advance(cfg, journal, Phase::RollingBack)?;
        }
        for name in [CANDIDATE, CANDIDATE_EFI] {
            remove_file(&root.join(name))?;
        }
        sync_dir(&root);
        let disk = cfg.disk_path();
        set_writable(&disk, true)?;
        if let Some(baseline) = journal.baseline {
            let now = identity(platform, cfg, &disk)?;
            if now.len != baseline.len || now.virtual_size != baseline.virtual_size {
                return message(
                    "The machine disk changed during the Chrome transaction; it was kept as it is",
                );
            }
        }
        let efi = root.join("baseline").join("efi-vars.fd");
        if let Some(bytes) = read_optional(&efi)? {
            if journal.baseline_efi.as_deref() != Some(sha256_bytes(&bytes).as_str()) {
                return message("The saved EFI variables are damaged; the journal was kept");
            }
            if read_optional(&cfg.efi_vars_path())?.as_deref() != Some(bytes.as_slice()) {
                atomic_write_bytes(&cfg.efi_vars_path(), &bytes, 0o600)?;
            }
        }
        for (index, record) in journal.records.iter().enumerate() {
            if index == 1 {
                fault(FaultPoint::DuringRollback)?;
            }
            let path = absolute(cfg, &record.path)?;
            match &record.before {
                Some(hash) => {
                    let bytes = fs::read(baseline_copy(cfg, index))?;
                    if &sha256_bytes(&bytes) != hash {
                        return message(format!(
                            "The saved copy of {} is damaged; the journal was kept",
                            record.path
                        ));
                    }
                    if read_optional(&path)?.as_deref() != Some(bytes.as_slice()) {
                        atomic_write_bytes(&path, &bytes, 0o600)?;
                    }
                }
                None => remove_file(&path)?,
            }
        }
        verify_records(cfg, journal, false)?;
        advance(cfg, journal, Phase::RolledBack)?;
    }
    platform.log("Restored the machine state from before the Chrome transaction");
    cleanup(cfg)
}

fn roll_forward(platform: &mut dyn Platform, cfg: &Config, journal: &mut Journal) -> Result<()> {
    let root = dir(cfg);
    let disk = cfg.disk_path();
    set_writable(&disk, true)?;
    if journal.phase == Phase::Committing {
        if !root.join(CANDIDATE).is_file() {
            return message("The staged Chrome changes are missing; the journal was kept");
        }
        platform.log("Merging the verified Chrome changes into the machine disk");
        platform.merge(cfg, &root, CANDIDATE)?;
        let now = identity(platform, cfg, &disk)?;
        if journal
            .baseline
            .is_some_and(|baseline| baseline.virtual_size != now.virtual_size)
        {
            return message("The committed Chrome disk does not match its journal; it was kept");
        }
        advance(cfg, journal, Phase::Committed)?;
    }
    let efi = root.join(CANDIDATE_EFI);
    if let Some(bytes) = read_optional(&efi)? {
        if journal.candidate_efi.as_deref() == Some(sha256_bytes(&bytes).as_str())
            && read_optional(&cfg.efi_vars_path())?.as_deref() != Some(bytes.as_slice())
        {
            atomic_write_bytes(&cfg.efi_vars_path(), &bytes, 0o600)?;
        }
    } else if journal.candidate_efi.is_some()
        && read_optional(&cfg.efi_vars_path())?.map(|bytes| sha256_bytes(&bytes))
            != journal.candidate_efi
    {
        return message("The committed EFI variables are missing; the journal was kept");
    }
    for (index, record) in journal.records.iter().enumerate() {
        let Some(hash) = &record.after else { continue };
        let path = absolute(cfg, &record.path)?;
        let current = read_optional(&path)?;
        if current.as_deref().map(sha256_bytes).as_ref() == Some(hash) {
            continue;
        }
        let bytes = fs::read(staged_copy(cfg, index))?;
        if &sha256_bytes(&bytes) != hash {
            return message(format!(
                "The staged copy of {} is damaged; the journal was kept",
                record.path
            ));
        }
        atomic_write_bytes(&path, &bytes, 0o600)?;
        if index == 0 {
            fault(FaultPoint::BetweenPublication)?;
        }
    }
    verify_records(cfg, journal, true)?;
    platform.log("Published the Chrome provisioning records");
    cleanup(cfg)
}

fn verify_records(cfg: &Config, journal: &Journal, forward: bool) -> Result<()> {
    for record in &journal.records {
        let expected = if forward {
            record.after.as_ref().or(record.before.as_ref())
        } else {
            record.before.as_ref()
        };
        let path = absolute(cfg, &record.path)?;
        let actual = read_optional(&path)?.map(|bytes| sha256_bytes(&bytes));
        let unchanged_forward = forward && record.after.is_none();
        if !unchanged_forward && actual.as_ref() != expected {
            return message(format!(
                "{} does not match the Chrome journal after recovery",
                record.path
            ));
        }
    }
    Ok(())
}

/// Delete staging files first and the journal last, so an interrupted
/// cleanup still finds the journal and finishes on the next pass.
fn cleanup(cfg: &Config) -> Result<()> {
    let root = dir(cfg);
    for name in [CANDIDATE, CANDIDATE_EFI] {
        remove_file(&root.join(name))?;
    }
    sync_dir(&root);
    fault(FaultPoint::DuringCleanup)?;
    for sub in ["baseline", "next"] {
        crate::util::remove_path(&root.join(sub))?;
    }
    remove_file(&journal_path(cfg))?;
    sync_dir(&root);
    crate::util::remove_path(&root)?;
    sync_dir(&cfg.instance_dir());
    Ok(())
}

/// Disk operations through `qemu-img` with relative operands.
pub fn qemu_img(cfg: &Config, dir: &Path, args: &[&str], timeout: Duration) -> Result<String> {
    let tool = std::path::absolute(crate::vm::resolve_qemu_img(cfg)?)?;
    let mut argv = vec![tool.display().to_string()];
    argv.extend(args.iter().map(|arg| (*arg).to_string()));
    let output = crate::util::capture_env(&argv, timeout, None, Some(dir), None);
    if output.code != 0 {
        return message(format!(
            "qemu-img {} failed (exit {}): {}",
            args.first().copied().unwrap_or_default(),
            output.code,
            output.output.trim()
        ));
    }
    Ok(output.output)
}

pub fn qemu_image_info(cfg: &Config, path: &Path) -> Result<ImageInfo> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return message("invalid disk path");
    };
    let text = qemu_img(
        cfg,
        parent,
        &["info", "--output=json", name],
        Duration::from_secs(120),
    )?;
    let info: Value = serde_json::from_str(&text)?;
    Ok(ImageInfo {
        virtual_size: info["virtual-size"].as_u64().unwrap_or(0),
        actual_size: info["actual-size"].as_u64().unwrap_or(0),
        standalone: info["format"].as_str() == Some("qcow2")
            && info["backing-filename"].is_null()
            && info.pointer("/format-specific/data/data-file").is_none(),
        snapshots: info["snapshots"].as_array().map_or(0, Vec::len),
    })
}

#[cfg(test)]
#[path = "chrome_recovery_tests.rs"]
mod tests;
