use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Stands in for ssh: a local forward binds its port like ssh would.
struct FakeTunnel {
    _listener: Option<TcpListener>,
    alive: Arc<AtomicBool>,
}

impl Tunnel for FakeTunnel {
    fn alive(&mut self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

struct Fake {
    session: AtomicU32,
    alive: Mutex<Vec<Arc<AtomicBool>>>,
    fail: AtomicBool,
    opened: Mutex<Vec<(Direction, u16, u16)>>,
}

impl Fake {
    fn new() -> Self {
        Self {
            session: AtomicU32::new(1),
            alive: Mutex::new(Vec::new()),
            fail: AtomicBool::new(false),
            opened: Mutex::new(Vec::new()),
        }
    }
    fn kill_all(&self) {
        for flag in self.alive.lock().unwrap().iter() {
            flag.store(false, Ordering::SeqCst);
        }
    }
}

impl Opener for Fake {
    fn session(&self) -> Option<u32> {
        Some(self.session.load(Ordering::SeqCst)).filter(|session| *session != 0)
    }
    fn open(
        &self,
        forward: &SavedForward,
        host_port: u16,
    ) -> std::result::Result<Box<dyn Tunnel>, OpenError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(OpenError::Failed("connection refused".into()));
        }
        let listener = match forward.direction {
            Direction::Local => Some(
                TcpListener::bind(("127.0.0.1", host_port))
                    .map_err(|error| OpenError::PortTaken(error.to_string()))?,
            ),
            Direction::Reverse => None,
        };
        let alive = Arc::new(AtomicBool::new(true));
        self.alive.lock().unwrap().push(alive.clone());
        self.opened
            .lock()
            .unwrap()
            .push((forward.direction, forward.guest_port, host_port));
        Ok(Box::new(FakeTunnel {
            _listener: listener,
            alive,
        }))
    }
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        stop_dir(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir() -> Dir {
    let mut id = [0u8; 6];
    crate::util::random_bytes(&mut id).unwrap();
    let path = std::env::temp_dir().join(format!("cabin-ports-{}", crate::util::hex_lower(&id)));
    std::fs::create_dir_all(&path).unwrap();
    Dir(path)
}

/// A free port with a free successor, so tests can collide on purpose.
fn free_pair() -> u16 {
    loop {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        if port < 65_000 && !answers(port) && !answers(port + 1) {
            return port;
        }
    }
}

#[test]
fn a_free_guest_port_is_forwarded_on_the_same_local_port() {
    let dir = dir();
    let fake = Fake::new();
    let port = free_pair();
    let views = add_with(
        &dir.0,
        &fake,
        Direction::Local,
        port,
        None,
        Some("web".into()),
    )
    .unwrap();
    assert_eq!(views[0].state, ForwardState::Active);
    assert_eq!(
        views[0].address.as_deref(),
        Some(format!("127.0.0.1:{port}").as_str())
    );
    assert_eq!(views[0].conflict, None);
    assert_eq!(saved(&dir.0).unwrap()[0].host_port, Some(port));
    assert_eq!(
        local_url(&dir.0, port),
        Some(format!("http://127.0.0.1:{port}/"))
    );
}

#[test]
fn a_local_collision_moves_to_the_next_port_and_says_why() {
    let dir = dir();
    let fake = Fake::new();
    let port = free_pair();
    let _taken = TcpListener::bind(("127.0.0.1", port)).unwrap();
    let views = add_with(&dir.0, &fake, Direction::Local, port, None, None).unwrap();
    assert_eq!(
        views[0].address.as_deref(),
        Some(format!("127.0.0.1:{}", port + 1).as_str())
    );
    assert!(
        views[0]
            .conflict
            .as_deref()
            .unwrap()
            .contains(&format!("127.0.0.1:{port} is in use"))
    );
    // The actual port is remembered and preferred after a reconnect.
    assert_eq!(saved(&dir.0).unwrap()[0].host_port, Some(port + 1));
}

#[test]
fn forwards_are_restored_after_a_reconnect_on_their_saved_port() {
    let dir = dir();
    let fake = Fake::new();
    let port = free_pair();
    add_with(&dir.0, &fake, Direction::Local, port, None, None).unwrap();
    // The guest restarts: the old tunnels die with the old session.
    fake.kill_all();
    fake.session.store(2, Ordering::SeqCst);
    let views = reconcile_with(&dir.0, &fake).unwrap();
    assert_eq!(views[0].state, ForwardState::Active);
    assert_eq!(
        views[0].address.as_deref(),
        Some(format!("127.0.0.1:{port}").as_str())
    );
    assert_eq!(views[0].error, None, "a reconnect is not a failure");
    assert_eq!(fake.opened.lock().unwrap().len(), 2);
    // While disconnected nothing is started, and the forward stays saved.
    fake.kill_all();
    fake.session.store(0, Ordering::SeqCst);
    let views = reconcile_with(&dir.0, &fake).unwrap();
    assert_eq!(views[0].state, ForwardState::Stopped);
    assert_eq!(saved(&dir.0).unwrap().len(), 1);
}

#[test]
fn a_failing_forward_backs_off_until_retried() {
    let dir = dir();
    let fake = Fake::new();
    fake.fail.store(true, Ordering::SeqCst);
    let port = free_pair();
    let views = add_with(&dir.0, &fake, Direction::Local, port, None, None).unwrap();
    assert_eq!(views[0].state, ForwardState::Failed);
    assert!(views[0].retry_at.is_some());
    fake.fail.store(false, Ordering::SeqCst);
    assert_eq!(
        reconcile_with(&dir.0, &fake).unwrap()[0].state,
        ForwardState::Failed,
        "still backing off"
    );
    let id = views[0].saved.id.clone();
    assert_eq!(
        retry_with(&dir.0, &fake, &id).unwrap()[0].state,
        ForwardState::Active
    );
}

#[test]
fn reverse_forwards_are_explicit_and_loopback() {
    let dir = dir();
    let fake = Fake::new();
    assert!(
        add_with(&dir.0, &fake, Direction::Reverse, 8000, None, None).is_err(),
        "a Mac port is required"
    );
    let views = add_with(&dir.0, &fake, Direction::Reverse, 8000, Some(3000), None).unwrap();
    assert_eq!(
        views[0].address.as_deref(),
        Some("127.0.0.1:8000 in the machine")
    );
    assert_eq!(
        fake.opened.lock().unwrap()[0],
        (Direction::Reverse, 8000, 3000)
    );
    assert!(
        add_with(&dir.0, &fake, Direction::Reverse, 8000, Some(3001), None).is_err(),
        "one forward per port and direction"
    );
}

#[test]
fn closing_a_preview_keeps_the_saved_forward() {
    let home = dir();
    let cfg = Config {
        name: "agent".into(),
        home: home.0.clone(),
        ..Config::default()
    };
    let instance = cfg.instance_dir();
    std::fs::create_dir_all(&instance).unwrap();
    let fake = Fake::new();
    let port = free_pair();
    add_with(&instance, &fake, Direction::Local, port, None, None).unwrap();
    // The preview of this port uses the forward without starting its own.
    let url = crate::preview_forward::start(&cfg, port).unwrap();
    assert_eq!(url, format!("http://127.0.0.1:{port}/"));
    crate::preview_forward::close(&cfg, port).unwrap();
    assert_eq!(local_url(&instance, port), Some(url));
    assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());
    stop_dir(&instance);
}

#[test]
fn removing_a_forward_stops_it() {
    let dir = dir();
    let fake = Fake::new();
    let port = free_pair();
    let id = add_with(&dir.0, &fake, Direction::Local, port, None, None).unwrap()[0]
        .saved
        .id
        .clone();
    remove(&dir.0, &id).unwrap();
    assert_eq!(local_url(&dir.0, port), None);
    assert!(
        TcpListener::bind(("127.0.0.1", port)).is_ok(),
        "the port is released"
    );
}

#[test]
fn guest_listeners_are_parsed_without_internal_ports() {
    let output = "LISTEN 0 4096 127.0.0.53%lo:53 0.0.0.0:*\n\
LISTEN 0 128 0.0.0.0:22 0.0.0.0:*\n\
LISTEN 0 511 127.0.0.1:3000 0.0.0.0:* users:((\"node\",pid=41,fd=20))\n\
LISTEN 0 511 [::1]:3000 [::]:*\n\
LISTEN 0 5 127.0.0.1:5900 0.0.0.0:* users:((\"wayvnc\",pid=9,fd=3))\n\
LISTEN 0 100 [::]:8080 [::]:* users:((\"java\",pid=7,fd=9))\n";
    let forwards = vec![SavedForward {
        id: "f1".into(),
        direction: Direction::Local,
        guest_port: 3000,
        host_port: Some(3000),
        label: None,
    }];
    let listeners = parse_listeners(output, &forwards);
    let ports: Vec<u16> = listeners.iter().map(|listener| listener.port).collect();
    assert_eq!(ports, [53, 3000, 8080]);
    assert_eq!(listeners[0].address, "127.0.0.53");
    assert_eq!(listeners[1].process.as_deref(), Some("node"));
    assert_eq!(listeners[1].forward_id.as_deref(), Some("f1"));
    assert_eq!(listeners[2].address, "::");
}
