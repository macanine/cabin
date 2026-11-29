//! Saved port forwards between the Mac and the guest, independent of
//! browser previews.
//!
//! A *local* forward makes a guest listener reachable at `127.0.0.1:<port>`
//! on the Mac, on the same port number when nothing there answers, else the
//! next free one of the following 20, else one the OS picks. A *reverse*
//! forward is the explicit opposite: a guest loopback port that reaches a
//! Mac loopback port. Both bind loopback only and run as one `ssh -N` each
//! over Cabin's SSH transport, so HTTP, HTTPS, WebSocket and raw TCP pass
//! through unchanged.
//!
//! Saved forwards live in `<instance>/ports.json` and are restored after the
//! guest reconnects (`reconcile`). A forward that keeps failing backs off
//! (30 s doubling to 10 min; five healthy minutes reset it). Port choice,
//! restore and backoff follow Orca (stablyai/orca@aa7691f:
//! `src/main/ssh/port-forwarding/forward-local-port-choice.ts`,
//! `src/main/ipc/ssh/ssh-port-forward-{persistence,unrestored}.ts`).

use std::collections::{HashMap, HashSet};
use std::net::{Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::util::{atomic_write_bytes, message, now_millis};
use crate::vm::Runtime;
use crate::{Error, Result};

const NEXT_PORT_ATTEMPTS: u16 = 20;
const OS_PORT_ATTEMPTS: usize = 5;
const READY_TIMEOUT: Duration = Duration::from_secs(8);
const RETRY_BASE_MS: i64 = 30_000;
const RETRY_MAX_MS: i64 = 10 * 60_000;
const HEALTHY_MS: i64 = 5 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    /// Guest port reachable on the Mac.
    Local,
    /// Mac port reachable inside the guest.
    Reverse,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct SavedForward {
    pub id: String,
    pub direction: Direction,
    pub guest_port: u16,
    /// For a local forward, the Mac port it last listened on (preferred
    /// next time); for a reverse one, the Mac port it reaches.
    pub host_port: Option<u16>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "bindings", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ForwardState {
    Active,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "bindings", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ForwardView {
    #[serde(flatten)]
    pub saved: SavedForward,
    pub state: ForwardState,
    /// Where it listens now: `127.0.0.1:<port>` on the Mac, or in the guest.
    pub address: Option<String>,
    /// Why it listens on another port than asked.
    pub conflict: Option<String>,
    pub error: Option<String>,
    /// Unix ms of the next automatic attempt while backing off.
    #[cfg_attr(feature = "bindings", ts(type = "number | null"))]
    pub retry_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "bindings", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct GuestListener {
    pub port: u16,
    pub address: String,
    pub process: Option<String>,
    /// A saved forward of this port, if any.
    pub forward_id: Option<String>,
}

/// A running tunnel: an `ssh -N` process, or a stand-in in tests.
pub trait Tunnel: Send {
    fn alive(&mut self) -> bool;
}

struct SshTunnel(Child);

impl Tunnel for SshTunnel {
    fn alive(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Opens tunnels. Production uses ssh; tests bind a listener.
pub trait Opener {
    /// Start `forward` listening on `host_port` (local) and wait until it does.
    /// An error that names a bind failure moves on to the next port.
    fn open(
        &self,
        forward: &SavedForward,
        host_port: u16,
    ) -> std::result::Result<Box<dyn Tunnel>, OpenError>;
    /// Identifies the guest session (QEMU pid); a new one restarts tunnels.
    fn session(&self) -> Option<u32>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    PortTaken(String),
    Failed(String),
}

struct Live {
    tunnel: Box<dyn Tunnel>,
    session: Option<u32>,
    host_port: u16,
    started_at: i64,
}

#[derive(Debug, Clone)]
struct Failure {
    message: String,
    attempts: u32,
    retry_at: i64,
}

#[derive(Default)]
struct Instance {
    live: HashMap<String, Live>,
    failures: HashMap<String, Failure>,
    conflicts: HashMap<String, String>,
}

static INSTANCES: OnceLock<Mutex<HashMap<PathBuf, Instance>>> = OnceLock::new();

fn instances() -> MutexGuard<'static, HashMap<PathBuf, Instance>> {
    INSTANCES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn ports_path(dir: &Path) -> PathBuf {
    dir.join("ports.json")
}

pub fn saved(dir: &Path) -> Result<Vec<SavedForward>> {
    match std::fs::read(ports_path(dir)) {
        Ok(bytes) => Ok(serde_json::from_slice::<SavedFile>(&bytes)?.forwards),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

#[derive(Serialize, Deserialize, Default)]
struct SavedFile {
    forwards: Vec<SavedForward>,
}

fn save(dir: &Path, forwards: &[SavedForward]) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(&SavedFile {
        forwards: forwards.to_vec(),
    })?;
    atomic_write_bytes(&ports_path(dir), &bytes, 0o600)
}

/// Whether anything on this Mac answers on loopback `port` (IPv4 or IPv6:
/// browsers try `[::1]` first for `localhost`).
fn answers(port: u16) -> bool {
    let probe = |address: SocketAddr| {
        TcpStream::connect_timeout(&address, Duration::from_millis(150)).is_ok()
    };
    probe(SocketAddr::from(([127, 0, 0, 1], port)))
        || probe(SocketAddr::from((Ipv6Addr::LOCALHOST, port)))
}

fn validate_port(port: u16, what: &str) -> Result<()> {
    if port == 0 {
        return message(format!("Choose a {what} port"));
    }
    Ok(())
}

/// Start one forward on a free local port (same number, the next 20, then
/// an OS port), skipping ports other saved forwards hold or reserve.
fn start_local(
    opener: &dyn Opener,
    forward: &SavedForward,
    reserved: &HashSet<u16>,
) -> std::result::Result<(Box<dyn Tunnel>, u16), String> {
    let first = forward.host_port.unwrap_or(forward.guest_port).max(1);
    let last = first.saturating_add(NEXT_PORT_ATTEMPTS - 1);
    let mut why = None;
    for candidate in first..=last {
        if reserved.contains(&candidate) || answers(candidate) {
            why.get_or_insert(format!("127.0.0.1:{candidate} is in use"));
            continue;
        }
        match opener.open(forward, candidate) {
            Ok(tunnel) => return Ok((tunnel, candidate)),
            Err(OpenError::PortTaken(reason)) => {
                why.get_or_insert(reason);
            }
            Err(OpenError::Failed(reason)) => return Err(reason),
        }
    }
    for _ in 0..OS_PORT_ATTEMPTS {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .and_then(|listener| listener.local_addr())
            .map_err(|error| error.to_string())?
            .port();
        if reserved.contains(&port) || answers(port) {
            continue;
        }
        match opener.open(forward, port) {
            Ok(tunnel) => return Ok((tunnel, port)),
            Err(OpenError::PortTaken(_)) => continue,
            Err(OpenError::Failed(reason)) => return Err(reason),
        }
    }
    Err(why.unwrap_or_else(|| "no free local port".into()))
}

/// Restore every saved forward that is not running on the current guest
/// session. Safe to call often: live ones are kept and failing ones wait.
pub fn reconcile_with(dir: &Path, opener: &dyn Opener) -> Result<Vec<ForwardView>> {
    let forwards = saved(dir)?;
    let session = opener.session();
    let now = now_millis();
    let mut all = instances();
    let state = all.entry(dir.to_path_buf()).or_default();
    let ids: HashSet<&str> = forwards.iter().map(|forward| forward.id.as_str()).collect();
    state.live.retain(|id, _| ids.contains(id.as_str()));
    let mut changed = false;
    let mut updated = forwards.clone();
    for forward in &forwards {
        if let Some(live) = state.live.get_mut(&forward.id) {
            if live.session == session && live.tunnel.alive() {
                continue;
            }
            let ran = now - live.started_at;
            let same_session = live.session == session;
            state.live.remove(&forward.id);
            // A tunnel that died on its own counts as a failure; one from
            // a replaced guest session just restarts.
            if session.is_some() && same_session && ran < HEALTHY_MS {
                note_failure(state, &forward.id, "the forward stopped", now, false);
            } else {
                state.failures.remove(&forward.id);
            }
        }
        if session.is_none() {
            continue;
        }
        if state
            .failures
            .get(&forward.id)
            .is_some_and(|failure| failure.retry_at > now)
        {
            continue;
        }
        let result = match forward.direction {
            Direction::Local => {
                let mut reserved: HashSet<u16> =
                    state.live.values().map(|live| live.host_port).collect();
                reserved.extend(
                    forwards
                        .iter()
                        .filter(|other| {
                            other.id != forward.id
                                && other.direction == Direction::Local
                                && !state.live.contains_key(&other.id)
                        })
                        .filter_map(|other| other.host_port),
                );
                start_local(opener, forward, &reserved)
            }
            Direction::Reverse => {
                let port = forward.host_port.unwrap_or(0);
                opener
                    .open(forward, port)
                    .map(|tunnel| (tunnel, port))
                    .map_err(|error| match error {
                        OpenError::PortTaken(reason) | OpenError::Failed(reason) => reason,
                    })
            }
        };
        match result {
            Ok((tunnel, host_port)) => {
                state.failures.remove(&forward.id);
                let preferred = forward.host_port.unwrap_or(forward.guest_port);
                if forward.direction == Direction::Local && host_port != preferred {
                    state.conflicts.insert(
                        forward.id.clone(),
                        format!("127.0.0.1:{preferred} is in use on this computer, so it listens on {host_port}"),
                    );
                } else {
                    state.conflicts.remove(&forward.id);
                }
                if forward.direction == Direction::Local
                    && forward.host_port.is_none()
                    && let Some(entry) = updated.iter_mut().find(|item| item.id == forward.id)
                {
                    entry.host_port = Some(host_port);
                    changed = true;
                }
                state.live.insert(
                    forward.id.clone(),
                    Live {
                        tunnel,
                        session,
                        host_port,
                        started_at: now,
                    },
                );
            }
            Err(reason) => note_failure(state, &forward.id, &reason, now, true),
        }
    }
    let views = views(&updated, state, now);
    drop(all);
    if changed {
        save(dir, &updated)?;
    }
    Ok(views)
}

fn note_failure(state: &mut Instance, id: &str, reason: &str, now: i64, starting: bool) {
    let attempts = state.failures.get(id).map_or(0, |failure| failure.attempts) + 1;
    let delay = (RETRY_BASE_MS << (attempts - 1).min(8)).min(RETRY_MAX_MS);
    state.failures.insert(
        id.to_string(),
        Failure {
            message: if starting {
                reason.to_string()
            } else {
                format!("{reason}; it will be restarted")
            },
            attempts,
            retry_at: now + delay,
        },
    );
}

fn views(forwards: &[SavedForward], state: &mut Instance, now: i64) -> Vec<ForwardView> {
    forwards
        .iter()
        .map(|forward| {
            let live = state.live.get_mut(&forward.id);
            let failure = state.failures.get(&forward.id);
            let active = live.is_some_and(|live| live.tunnel.alive());
            let host_port = state.live.get(&forward.id).map(|live| live.host_port);
            ForwardView {
                saved: forward.clone(),
                state: if active {
                    ForwardState::Active
                } else if failure.is_some() {
                    ForwardState::Failed
                } else {
                    ForwardState::Stopped
                },
                address: active.then(|| match forward.direction {
                    Direction::Local => format!("127.0.0.1:{}", host_port.unwrap_or_default()),
                    Direction::Reverse => {
                        format!("127.0.0.1:{} in the machine", forward.guest_port)
                    }
                }),
                conflict: active
                    .then(|| state.conflicts.get(&forward.id).cloned())
                    .flatten(),
                error: failure.map(|failure| failure.message.clone()),
                retry_at: failure
                    .map(|failure| failure.retry_at)
                    .filter(|at| *at > now),
            }
        })
        .collect()
}

/// Add a saved forward and start it at once (clearing any backoff).
pub fn add_with(
    dir: &Path,
    opener: &dyn Opener,
    direction: Direction,
    guest_port: u16,
    host_port: Option<u16>,
    label: Option<String>,
) -> Result<Vec<ForwardView>> {
    validate_port(guest_port, "machine")?;
    if direction == Direction::Reverse {
        validate_port(host_port.unwrap_or(0), "Mac")?;
    }
    let mut forwards = saved(dir)?;
    if forwards
        .iter()
        .any(|forward| forward.direction == direction && forward.guest_port == guest_port)
    {
        return message(format!(
            "Port {guest_port} already has a {} forward",
            match direction {
                Direction::Local => "machine-to-Mac",
                Direction::Reverse => "Mac-to-machine",
            }
        ));
    }
    let mut id = [0u8; 6];
    crate::util::random_bytes(&mut id)?;
    forwards.push(SavedForward {
        id: format!("pf-{}", crate::util::hex_lower(&id)),
        direction,
        guest_port,
        host_port,
        label: label
            .map(|label| label.trim().to_string())
            .filter(|label| !label.is_empty()),
    });
    save(dir, &forwards)?;
    reconcile_with(dir, opener)
}

pub fn remove(dir: &Path, id: &str) -> Result<Vec<SavedForward>> {
    let mut forwards = saved(dir)?;
    let before = forwards.len();
    forwards.retain(|forward| forward.id != id);
    if forwards.len() == before {
        return Err(Error::Message("That port forward no longer exists".into()));
    }
    save(dir, &forwards)?;
    if let Some(state) = instances().get_mut(dir) {
        state.live.remove(id);
        state.failures.remove(id);
        state.conflicts.remove(id);
    }
    Ok(forwards)
}

/// Retry now, ignoring backoff (the panel's Retry).
pub fn retry_with(dir: &Path, opener: &dyn Opener, id: &str) -> Result<Vec<ForwardView>> {
    if let Some(state) = instances().get_mut(dir) {
        state.failures.remove(id);
    }
    reconcile_with(dir, opener)
}

/// Stop every tunnel of this machine; saved forwards stay saved.
pub fn stop_dir(dir: &Path) {
    instances().remove(dir);
}

/// The live local address forwarding `guest_port`, if a saved forward has one.
pub fn local_url(dir: &Path, guest_port: u16) -> Option<String> {
    let forwards = saved(dir).ok()?;
    let mut all = instances();
    let state = all.get_mut(dir)?;
    forwards
        .iter()
        .filter(|forward| forward.direction == Direction::Local && forward.guest_port == guest_port)
        .find_map(|forward| {
            let live = state.live.get_mut(&forward.id)?;
            live.tunnel
                .alive()
                .then(|| format!("http://127.0.0.1:{}/", live.host_port))
        })
}

// ------------------------------------------------------------ production

/// Opens tunnels with Cabin's SSH arguments for the running machine.
pub struct SshOpener {
    runtime: Runtime,
}

impl SshOpener {
    pub fn new(cfg: &Config) -> Self {
        Self {
            runtime: Runtime::new(cfg),
        }
    }
}

impl Opener for SshOpener {
    fn session(&self) -> Option<u32> {
        self.runtime.pid().filter(|_| self.runtime.running())
    }

    fn open(
        &self,
        forward: &SavedForward,
        host_port: u16,
    ) -> std::result::Result<Box<dyn Tunnel>, OpenError> {
        let mut argv = self
            .runtime
            .ssh_argv(false)
            .map_err(|error| OpenError::Failed(error.to_string()))?;
        let destination = argv
            .pop()
            .ok_or_else(|| OpenError::Failed("Missing SSH target".into()))?;
        let spec = match forward.direction {
            Direction::Local => vec![
                "-L".to_string(),
                format!("127.0.0.1:{host_port}:localhost:{}", forward.guest_port),
            ],
            Direction::Reverse => vec![
                "-R".to_string(),
                format!("127.0.0.1:{}:127.0.0.1:{host_port}", forward.guest_port),
            ],
        };
        argv.extend([
            "-N".into(),
            "-T".into(),
            "-o".into(),
            "ExitOnForwardFailure=yes".into(),
            "-o".into(),
            "ServerAliveInterval=15".into(),
            "-o".into(),
            "ServerAliveCountMax=3".into(),
        ]);
        argv.extend(spec);
        argv.push(destination);
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        crate::util::no_window(&mut command);
        let child = command
            .spawn()
            .map_err(|error| OpenError::Failed(error.to_string()))?;
        let mut tunnel = SshTunnel(child);
        wait_ready(&mut tunnel, forward.direction, host_port)?;
        Ok(Box::new(tunnel))
    }
}

fn wait_ready(
    tunnel: &mut SshTunnel,
    direction: Direction,
    host_port: u16,
) -> std::result::Result<(), OpenError> {
    let deadline = Instant::now() + READY_TIMEOUT;
    // A reverse forward has nothing to probe here; ExitOnForwardFailure
    // makes ssh exit soon after a refused bind.
    let settle = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = tunnel.0.try_wait() {
            let mut stderr = String::new();
            if let Some(mut pipe) = tunnel.0.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
            }
            let reason = stderr
                .trim()
                .lines()
                .last()
                .unwrap_or("ssh exited")
                .to_string();
            return Err(
                if reason.contains("cannot listen to port")
                    || reason.contains("Address already in use")
                    || reason.contains("remote port forwarding failed")
                {
                    OpenError::PortTaken(reason)
                } else {
                    OpenError::Failed(reason)
                },
            );
        }
        let ready = match direction {
            Direction::Local => TcpStream::connect_timeout(
                &SocketAddr::from(([127, 0, 0, 1], host_port)),
                Duration::from_millis(200),
            )
            .is_ok(),
            Direction::Reverse => Instant::now() >= settle,
        };
        if ready {
            if let Some(pipe) = tunnel.0.stderr.take() {
                std::thread::spawn(move || std::io::copy(&mut { pipe }, &mut std::io::sink()));
            }
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    Err(OpenError::Failed("timed out".into()))
}

pub fn reconcile(cfg: &Config) -> Result<Vec<ForwardView>> {
    reconcile_with(&cfg.instance_dir(), &SshOpener::new(cfg))
}

pub fn add(
    cfg: &Config,
    direction: Direction,
    guest_port: u16,
    host_port: Option<u16>,
    label: Option<String>,
) -> Result<Vec<ForwardView>> {
    add_with(
        &cfg.instance_dir(),
        &SshOpener::new(cfg),
        direction,
        guest_port,
        host_port,
        label,
    )
}

pub fn retry(cfg: &Config, id: &str) -> Result<Vec<ForwardView>> {
    retry_with(&cfg.instance_dir(), &SshOpener::new(cfg), id)
}

/// Listening TCP sockets in the guest (`ss -Hltnp`), with any saved forward.
pub fn discover(cfg: &Config) -> Result<Vec<GuestListener>> {
    let runtime = Runtime::new(cfg);
    if !runtime.running() {
        return message("Start the machine to list its ports");
    }
    let (code, output) =
        runtime.ssh_capture("ss -Hltnp 2>/dev/null || ss -Hltn", Duration::from_secs(10));
    if code != 0 {
        return message(format!(
            "Could not list the machine's ports: {}",
            output.trim()
        ));
    }
    let forwards = saved(&cfg.instance_dir())?;
    Ok(parse_listeners(&output, &forwards))
}

/// SSH, the desktop viewer and Cabin's own services are not app ports.
const INTERNAL_PORTS: &[u16] = &[22, 5900];

pub fn parse_listeners(output: &str, forwards: &[SavedForward]) -> Vec<GuestListener> {
    let mut seen = HashSet::new();
    let mut listeners = Vec::new();
    for line in output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // State Recv-Q Send-Q Local Peer [Process]
        let Some(local) = fields.get(3) else { continue };
        let Some((address, port)) = local.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port.parse::<u16>() else {
            continue;
        };
        if INTERNAL_PORTS.contains(&port) || !seen.insert(port) {
            continue;
        }
        let address = address.trim_start_matches('[').trim_end_matches(']');
        let address = address.split('%').next().unwrap_or(address).to_string();
        let process = fields.get(5).and_then(|users| {
            let start = users.find("((\"")? + 3;
            let end = users[start..].find('"')? + start;
            Some(users[start..end].to_string())
        });
        listeners.push(GuestListener {
            port,
            forward_id: forwards
                .iter()
                .find(|forward| forward.direction == Direction::Local && forward.guest_port == port)
                .map(|forward| forward.id.clone()),
            address,
            process,
        });
    }
    listeners.sort_by_key(|listener| listener.port);
    listeners
}

#[cfg(test)]
#[path = "port_forward_tests.rs"]
mod tests;
