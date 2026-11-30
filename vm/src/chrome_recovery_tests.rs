use super::*;
use std::sync::MutexGuard;

static SERIAL: Mutex<()> = Mutex::new(());
const SENTINEL: &str = "sentinel: /home/dev/workspace/notes.txt\n";
const BASE_EFI: &[u8] = b"efi-before";

/// Disks are text files. An overlay starts with `OVERLAY <backing>` and
/// holds the lines written on top of it.
struct Fake {
    alive: bool,
    stops: usize,
    free: u64,
    mutate_error: bool,
    crash_mid_merge: std::cell::Cell<bool>,
}

impl Fake {
    fn new() -> Self {
        Self {
            alive: false,
            stops: 0,
            free: u64::MAX,
            mutate_error: false,
            crash_mid_merge: std::cell::Cell::new(false),
        }
    }
}

fn flatten_text(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    match text.strip_prefix("OVERLAY ") {
        Some(rest) => {
            let (backing, own) = rest.split_once('\n').unwrap();
            let base = path.parent().unwrap().join(backing);
            flatten_text(&base) + own
        }
        None => text,
    }
}

impl Platform for Fake {
    fn alive(&self, _: &Config) -> bool {
        self.alive
    }
    fn stop(&mut self, _: &Config) -> Result<()> {
        self.stops += 1;
        self.alive = false;
        Ok(())
    }
    fn image_info(&self, _: &Config, path: &Path) -> Result<ImageInfo> {
        if self.alive {
            return message("QEMU still holds the image lock");
        }
        let text = fs::read_to_string(path)?;
        Ok(ImageInfo {
            virtual_size: 1000,
            actual_size: text.len() as u64,
            standalone: !text.starts_with("OVERLAY "),
            snapshots: 0,
        })
    }
    fn create_overlay(&self, _: &Config, dir: &Path, base: &str, overlay: &str) -> Result<()> {
        fs::write(dir.join(overlay), format!("OVERLAY {base}\n"))?;
        Ok(())
    }
    fn merge(&self, _: &Config, dir: &Path, overlay: &str) -> Result<()> {
        // Like qemu-img: write each overlay cluster into the backing file.
        // Repeating it rewrites the same clusters; `-d` keeps the overlay.
        let text = fs::read_to_string(dir.join(overlay))?;
        let (backing, own) = text
            .strip_prefix("OVERLAY ")
            .unwrap()
            .split_once('\n')
            .unwrap();
        let base = dir.join(backing);
        for (index, line) in own.lines().enumerate() {
            let mut current = fs::read_to_string(&base)?;
            if !current.lines().any(|existing| existing == line) {
                current.push_str(line);
                current.push('\n');
                fs::write(&base, current)?;
            }
            if index == 0 && self.crash_mid_merge.replace(false) {
                return Err(Error::Message(CRASH.into()));
            }
        }
        Ok(())
    }
    fn free_bytes(&self, _: &Path) -> u64 {
        self.free
    }
    fn mutate(&mut self, staged: &Config) -> Result<Config> {
        let disk = staged.boot_disk_path();
        assert_ne!(
            disk,
            staged.disk_path(),
            "guest work must use the candidate"
        );
        self.alive = true;
        let mut text = fs::read_to_string(&disk)?;
        text.push_str("dpkg: google-chrome-stable\ndpkg: sway\n");
        fs::write(&disk, text)?;
        fs::write(staged.boot_efi_vars_path(), b"efi-after")?;
        if self.mutate_error {
            return message("apt-get install failed (exit 100)");
        }
        let mut cfg = staged.clone();
        cfg.desktop_chrome = true;
        Ok(cfg)
    }
    fn verify(&mut self, staged: &Config) -> Result<Vec<(PathBuf, Vec<u8>)>> {
        assert!(flatten_text(&staged.boot_disk_path()).contains(SENTINEL));
        Ok(record_paths(staged)
            .into_iter()
            .map(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (path, format!("new {name}").into_bytes())
            })
            .collect())
    }
    fn log(&self, text: &str) {
        let _ = text;
    }
}

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = crate::util::remove_path(&self.0);
    }
}

struct Machine {
    _guard: MutexGuard<'static, ()>,
    _home: Home,
    cfg: Config,
}

/// A machine with a committed disk holding user data and, for a repair,
/// a working Chrome install's records.
fn machine(installed: bool) -> Machine {
    let guard = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    inject_fault(None);
    let mut id = [0u8; 8];
    crate::util::random_bytes(&mut id).unwrap();
    let home = Home(std::env::temp_dir().join(format!(
        "cabin-chrome-recovery-{}-{}",
        std::process::id(),
        id.iter().map(|b| format!("{b:02x}")).collect::<String>()
    )));
    let cfg = Config {
        name: "agent".into(),
        home: home.0.clone(),
        ..Config::default()
    };
    fs::create_dir_all(cfg.instance_dir()).unwrap();
    fs::write(cfg.disk_path(), format!("ubuntu\n{SENTINEL}")).unwrap();
    fs::write(cfg.efi_vars_path(), BASE_EFI).unwrap();
    fs::write(
        cfg.instance_meta_path(),
        r#"{"created_at": 1700000000000, "name": "agent", "old": true}"#,
    )
    .unwrap();
    if installed {
        for path in record_paths(&cfg).into_iter().skip(1) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"working chrome").unwrap();
        }
    }
    Machine {
        _guard: guard,
        _home: home,
        cfg,
    }
}

struct Snapshot(Vec<(PathBuf, Option<Vec<u8>>)>);

fn snapshot(cfg: &Config) -> Snapshot {
    let mut paths = record_paths(cfg);
    paths.extend([cfg.disk_path(), cfg.efi_vars_path()]);
    Snapshot(
        paths
            .into_iter()
            .map(|path| {
                let bytes = read_optional(&path).unwrap();
                (path, bytes)
            })
            .collect(),
    )
}

fn assert_restored(cfg: &Config, before: &Snapshot) {
    for (path, bytes) in &before.0 {
        assert_eq!(
            &read_optional(path).unwrap(),
            bytes,
            "{} was not restored",
            path.display()
        );
    }
    assert_clean(cfg);
}

fn assert_committed(cfg: &Config) {
    let disk = fs::read_to_string(cfg.disk_path()).unwrap();
    assert!(disk.contains(SENTINEL), "user data must survive the commit");
    assert!(disk.contains("google-chrome-stable"));
    assert!(
        !disk.starts_with("OVERLAY"),
        "the committed disk is standalone"
    );
    assert_eq!(fs::read(cfg.efi_vars_path()).unwrap(), b"efi-after");
    for path in record_paths(cfg) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(fs::read(&path).unwrap(), format!("new {name}").into_bytes());
    }
    assert_clean(cfg);
}

fn assert_clean(cfg: &Config) {
    assert!(!dir(cfg).exists(), "the recovery directory must be gone");
    assert!(
        !fs::metadata(cfg.disk_path())
            .unwrap()
            .permissions()
            .readonly(),
        "the committed disk must be writable again"
    );
}

fn install(fake: &mut Fake, cfg: &Config) -> Result<Outcome> {
    let mut next = cfg.clone();
    next.desktop_env = Some("sway".into());
    run(fake, cfg, &next, Kind::Install)
}

#[test]
fn a_verified_install_commits_the_disk_records_and_efi_vars() {
    let m = machine(false);
    let mut fake = Fake::new();
    fake.alive = true;
    assert_eq!(
        install(&mut fake, &m.cfg).unwrap(),
        Outcome::Committed(Kind::Install)
    );
    assert_committed(&m.cfg);
    assert_eq!(reconcile(&mut fake, &m.cfg).unwrap(), Outcome::Clean);
}

#[test]
fn a_failure_before_the_commit_restores_the_baseline() {
    for point in [
        FaultPoint::AfterGuestMutation,
        FaultPoint::AfterVerification,
        FaultPoint::BeforeCommit,
    ] {
        let m = machine(false);
        let before = snapshot(&m.cfg);
        inject_fault(Some((point, FaultKind::Fail)));
        let error = install(&mut Fake::new(), &m.cfg).unwrap_err().to_string();
        assert!(
            error.contains("previous machine state was restored"),
            "{point:?}: {error}"
        );
        assert_restored(&m.cfg, &before);
    }
}

#[test]
fn a_guest_failure_after_real_mutation_is_discarded() {
    let m = machine(false);
    let before = snapshot(&m.cfg);
    let mut fake = Fake::new();
    fake.mutate_error = true;
    assert!(install(&mut fake, &m.cfg).is_err());
    assert_restored(&m.cfg, &before);
    // A retry on the restored machine succeeds.
    install(&mut Fake::new(), &m.cfg).unwrap();
    assert_committed(&m.cfg);
}

#[test]
fn a_failure_after_the_commit_rolls_forward() {
    for point in [
        FaultPoint::AfterCommit,
        FaultPoint::BetweenPublication,
        FaultPoint::DuringCleanup,
    ] {
        let m = machine(false);
        inject_fault(Some((point, FaultKind::Fail)));
        install(&mut Fake::new(), &m.cfg).unwrap_or_else(|e| panic!("{point:?}: {e}"));
        assert_committed(&m.cfg);
    }
}

#[test]
fn restart_from_every_durable_phase_recovers_the_right_side() {
    let cases = [
        (FaultPoint::AfterGuestMutation, false),
        (FaultPoint::AfterVerification, false),
        (FaultPoint::BeforeCommit, false),
        (FaultPoint::AfterCommit, true),
        (FaultPoint::BetweenPublication, true),
        (FaultPoint::DuringCleanup, true),
    ];
    for (point, forward) in cases {
        let m = machine(true);
        let before = snapshot(&m.cfg);
        inject_fault(Some((point, FaultKind::Crash)));
        let mut fake = Fake::new();
        let error = install(&mut fake, &m.cfg).unwrap_err();
        assert!(is_crash(&error), "{point:?}");
        assert!(
            pending(&m.cfg),
            "{point:?}: the journal must survive an abrupt exit"
        );
        // The app restarts: QEMU may still be running the candidate.
        let mut restarted = Fake::new();
        restarted.alive = point != FaultPoint::AfterCommit;
        let outcome = reconcile(&mut restarted, &m.cfg).unwrap();
        if forward {
            assert_eq!(outcome, Outcome::Committed(Kind::Install), "{point:?}");
            assert_committed(&m.cfg);
        } else {
            assert_eq!(outcome, Outcome::RolledBack(Kind::Install), "{point:?}");
            assert_restored(&m.cfg, &before);
        }
        assert!(
            !restarted.alive,
            "{point:?}: recovery stops the candidate VM"
        );
        assert_eq!(reconcile(&mut restarted, &m.cfg).unwrap(), Outcome::Clean);
    }
}

#[test]
fn an_interrupted_recovery_can_be_repeated() {
    let m = machine(true);
    let before = snapshot(&m.cfg);
    inject_fault(Some((FaultPoint::BeforeCommit, FaultKind::Crash)));
    assert!(install(&mut Fake::new(), &m.cfg).is_err());
    inject_fault(Some((FaultPoint::DuringRollback, FaultKind::Crash)));
    assert!(reconcile(&mut Fake::new(), &m.cfg).is_err());
    assert_eq!(load(&m.cfg).unwrap().unwrap().phase, Phase::RollingBack);
    inject_fault(Some((FaultPoint::DuringCleanup, FaultKind::Crash)));
    assert!(reconcile(&mut Fake::new(), &m.cfg).is_err());
    assert_eq!(load(&m.cfg).unwrap().unwrap().phase, Phase::RolledBack);
    assert_eq!(
        reconcile(&mut Fake::new(), &m.cfg).unwrap(),
        Outcome::RolledBack(Kind::Install)
    );
    assert_restored(&m.cfg, &before);
}

#[test]
fn a_failed_repair_restores_the_working_install() {
    let m = machine(true);
    let before = snapshot(&m.cfg);
    let mut fake = Fake::new();
    fake.alive = true;
    inject_fault(Some((FaultPoint::AfterVerification, FaultKind::Fail)));
    let next = m.cfg.clone();
    assert!(run(&mut fake, &m.cfg, &next, Kind::Repair).is_err());
    assert_restored(&m.cfg, &before);
    for path in record_paths(&m.cfg).into_iter().skip(1) {
        assert_eq!(fs::read(path).unwrap(), b"working chrome");
    }
}

#[test]
fn a_failed_recovery_is_recorded_and_keeps_the_journal() {
    let m = machine(false);
    inject_fault(Some((FaultPoint::BeforeCommit, FaultKind::Crash)));
    assert!(install(&mut Fake::new(), &m.cfg).is_err());
    // Damage a saved copy: recovery must refuse to guess.
    fs::write(dir(&m.cfg).join("baseline").join("0.bin"), b"tampered").unwrap();
    let error = reconcile(&mut Fake::new(), &m.cfg).unwrap_err().to_string();
    assert!(error.contains("damaged"), "{error}");
    let status = status(&m.cfg).unwrap().unwrap();
    assert!(status.error.unwrap().starts_with("Recovery failed"));
    assert!(!status.committed);
}

#[test]
fn preflight_failures_change_nothing() {
    let m = machine(false);
    let before = snapshot(&m.cfg);
    let mut fake = Fake::new();
    fake.free = 1024;
    let error = install(&mut fake, &m.cfg).unwrap_err().to_string();
    assert!(error.contains("free host disk space"), "{error}");
    assert_eq!(fake.stops, 0, "preflight runs before the machine stops");
    assert_restored(&m.cfg, &before);
}

#[test]
fn a_journal_from_a_replaced_machine_never_touches_the_new_disk() {
    let m = machine(false);
    inject_fault(Some((FaultPoint::AfterVerification, FaultKind::Crash)));
    assert!(install(&mut Fake::new(), &m.cfg).is_err());
    // Erase and reinstall replaces the disk file and instance metadata.
    fs::remove_file(m.cfg.disk_path()).unwrap();
    fs::write(m.cfg.disk_path(), "reinstalled\n").unwrap();
    fs::write(
        m.cfg.instance_meta_path(),
        r#"{"created_at": 1800000000000}"#,
    )
    .unwrap();
    assert_eq!(reconcile(&mut Fake::new(), &m.cfg).unwrap(), Outcome::Clean);
    assert_eq!(
        fs::read_to_string(m.cfg.disk_path()).unwrap(),
        "reinstalled\n"
    );
    assert!(!dir(&m.cfg).exists());
}

#[test]
fn the_legacy_transaction_file_is_not_this_format() {
    let m = machine(false);
    fs::write(
        crate::chrome_feature::legacy_transaction_path(&m.cfg),
        r#"{"snapshot": "chrome-pre"}"#,
    )
    .unwrap();
    assert!(!pending(&m.cfg));
    assert_eq!(reconcile(&mut Fake::new(), &m.cfg).unwrap(), Outcome::Clean);
    fs::create_dir_all(dir(&m.cfg)).unwrap();
    fs::write(journal_path(&m.cfg), r#"{"format": "other"}"#).unwrap();
    assert!(
        load(&m.cfg)
            .unwrap_err()
            .to_string()
            .contains("unknown format")
    );
}

#[test]
fn journal_paths_cannot_escape_the_data_directory() {
    let m = machine(false);
    assert!(absolute(&m.cfg, "../etc/passwd").is_err());
    assert!(absolute(&m.cfg, "instances/agent/instance.json").is_ok());
    for path in record_paths(&m.cfg) {
        assert_eq!(
            absolute(&m.cfg, &relative(&m.cfg, &path).unwrap()).unwrap(),
            path
        );
    }
}

#[test]
fn a_merge_interrupted_by_an_abrupt_exit_is_repeated() {
    let m = machine(false);
    let mut fake = Fake::new();
    fake.crash_mid_merge.set(true);
    assert!(is_crash(&install(&mut fake, &m.cfg).unwrap_err()));
    let partial = fs::read_to_string(m.cfg.disk_path()).unwrap();
    assert!(partial.contains("google-chrome-stable") && !partial.contains("sway"));
    assert_eq!(load(&m.cfg).unwrap().unwrap().phase, Phase::Committing);
    assert_eq!(
        reconcile(&mut Fake::new(), &m.cfg).unwrap(),
        Outcome::Committed(Kind::Install)
    );
    assert_committed(&m.cfg);
    let disk = fs::read_to_string(m.cfg.disk_path()).unwrap();
    assert_eq!(disk.matches("google-chrome-stable").count(), 1);
}

#[test]
fn the_commit_needs_space_only_for_the_changes() {
    let m = machine(false);
    // Room for the staged changes and the reserve, not a second disk copy.
    let mut fake = Fake::new();
    fake.free = STAGE_HEADROOM + crate::readiness::IMAGE_HEADROOM_GB * GIB;
    install(&mut fake, &m.cfg).unwrap();
    assert_committed(&m.cfg);
}
