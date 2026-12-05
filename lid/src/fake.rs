//! Fake-`org.freedesktop.login1` auf einem **privaten** Bus — nur fuer Tests.
//!
//! Die Tests laufen nie gegen den System-Bus: ein eigener `dbus-daemon --session` bekommt einen
//! Unix-Socket im Temp-Ordner, und dieser Fake besitzt dort den Namen `org.freedesktop.login1`.
//! Es wird kein echter Suspend ausgeloest und kein echter Inhibitor auf dem System gehalten.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zbus::blocking::Connection;
use zbus::interface;
use zbus::zvariant::{OwnedFd, OwnedValue, Value};

/// Aufrufe, die der Fake gesehen hat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Inhibit {
        what: String,
        who: String,
        why: String,
        mode: String,
    },
    /// Die Methode, die `systemctl suspend -i` benutzt.
    SuspendWithFlags(u64),
    /// Die alte Methode — der Test schlaegt fehl, wenn sie benutzt wird.
    Suspend(bool),
    Sleep(u64),
}

#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<Call>>,
}

impl Recorder {
    fn push(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }
}

struct FakeLogin1 {
    lid_closed: Arc<Mutex<bool>>,
    recorder: Arc<Recorder>,
}

#[interface(name = "org.freedesktop.login1.Manager")]
impl FakeLogin1 {
    #[zbus(property)]
    fn lid_closed(&self) -> bool {
        *self.lid_closed.lock().unwrap()
    }

    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> OwnedFd {
        self.recorder.push(Call::Inhibit {
            what: what.to_string(),
            who: who.to_string(),
            why: why.to_string(),
            mode: mode.to_string(),
        });
        let file = std::fs::File::open("/dev/null").expect("/dev/null");
        OwnedFd::from(std::os::fd::OwnedFd::from(file))
    }

    fn suspend_with_flags(&self, flags: u64) {
        self.recorder.push(Call::SuspendWithFlags(flags));
    }

    fn suspend(&self, interactive: bool) {
        self.recorder.push(Call::Suspend(interactive));
    }

    fn sleep(&self, flags: u64) {
        self.recorder.push(Call::Sleep(flags));
    }

    /// Wie logind: die Inhibitoren, die gerade gehalten werden (`a(ssssuu)`).
    fn list_inhibitors(&self) -> Vec<(String, String, String, String, u32, u32)> {
        let uid = std::fs::metadata("/proc/self")
            .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
            .unwrap_or(0);
        self.recorder
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter_map(|call| match call {
                Call::Inhibit { what, who, why, mode } => Some((
                    what.clone(),
                    who.clone(),
                    why.clone(),
                    mode.clone(),
                    uid,
                    std::process::id(),
                )),
                _ => None,
            })
            .collect()
    }
}

/// Privater Bus samt Fake-logind. Beides endet mit dem `drop` dieses Werts.
pub struct PrivateBus {
    address: String,
    dir: PathBuf,
    daemon: Child,
    conn: Connection,
    lid_closed: Arc<Mutex<bool>>,
    recorder: Arc<Recorder>,
}

impl PrivateBus {
    pub fn start(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("shm-lid-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("Temp-Ordner anlegen");
        let socket = dir.join("bus");
        let address = format!("unix:path={}", socket.display());

        // Ohne --fork: der Daemon bleibt unser Kind und laesst sich im Drop beenden.
        let daemon = Command::new("dbus-daemon")
            .args(["--session", "--address", &address])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("dbus-daemon starten");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !socket.exists() {
            assert!(Instant::now() < deadline, "dbus-daemon-Socket fehlt: {address}");
            std::thread::sleep(Duration::from_millis(20));
        }

        let lid_closed = Arc::new(Mutex::new(false));
        let recorder = Arc::new(Recorder::default());
        let conn = zbus::blocking::connection::Builder::address(address.as_str())
            .expect("Adresse parsen")
            .name("org.freedesktop.login1")
            .expect("Namen anfordern")
            .serve_at(
                "/org/freedesktop/login1",
                FakeLogin1 {
                    lid_closed: lid_closed.clone(),
                    recorder: recorder.clone(),
                },
            )
            .expect("Fake-logind registrieren")
            .build()
            .expect("Verbindung zum privaten Bus");

        Self {
            address,
            dir,
            daemon,
            conn,
            lid_closed,
            recorder,
        }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn calls(&self) -> Vec<Call> {
        self.recorder.calls.lock().unwrap().clone()
    }

    /// Setzt `LidClosed` und meldet es wie logind per `PropertiesChanged`.
    pub fn set_lid_closed(&self, value: bool) {
        *self.lid_closed.lock().unwrap() = value;
        let mut changed = HashMap::new();
        changed.insert(
            "LidClosed".to_string(),
            OwnedValue::try_from(Value::from(value)).expect("Wert umwandeln"),
        );
        self.conn
            .emit_signal(
                None::<()>,
                "/org/freedesktop/login1",
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
                &(
                    "org.freedesktop.login1.Manager",
                    changed,
                    Vec::<String>::new(),
                ),
            )
            .expect("PropertiesChanged senden");
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
