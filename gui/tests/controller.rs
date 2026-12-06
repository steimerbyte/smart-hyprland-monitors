//! Der Controller gegen einen Mock auf einem eigenen Bus — derselbe Pfad, den die
//! Knöpfe der GUI auslösen.

use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use shm_dbus as dbus;
use shm_gui::core::Controller;
use shm_gui::dbus::Client;
use shm_gui::worker::{self, Cmd, Event};

struct Session {
    daemon: Child,
    address: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn session() -> Session {
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--print-address=1", "--nofork"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon startet nicht");
    let mut line = String::new();
    use std::io::BufRead;
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    Session {
        daemon: child,
        address: line.trim().to_string(),
    }
}

struct Mock {
    outputs: std::sync::Mutex<Vec<dbus::Output>>,
    delay: std::time::Duration,
}

fn state(mode: &str, refresh: f64, position: &str) -> dbus::OutputState {
    dbus::OutputState {
        enabled: true,
        mode: mode.to_string(),
        refresh,
        position: position.to_string(),
        scale: 1.0,
        transform: "normal".to_string(),
        vrr: false,
    }
}

impl dbus::Backend for Mock {
    fn list_outputs(&self) -> Result<Vec<dbus::Output>, dbus::Error> {
        Ok(self.outputs.lock().unwrap().clone())
    }

    fn get_output(&self, name: &str) -> Result<dbus::Output, dbus::Error> {
        self.outputs
            .lock()
            .unwrap()
            .iter()
            .find(|o| o.name == name)
            .cloned()
            .ok_or_else(|| dbus::Error::NoSuchOutput(name.to_string()))
    }

    fn set_output(&self, name: &str, patch: dbus::OutputPatch) -> Result<(), dbus::Error> {
        let mut outputs = self.outputs.lock().unwrap();
        let output = outputs
            .iter_mut()
            .find(|o| o.name == name)
            .ok_or_else(|| dbus::Error::NoSuchOutput(name.to_string()))?;
        if let Some(v) = patch.position {
            output.desired.position = v;
        }
        if let Some(v) = patch.scale {
            output.desired.scale = v;
        }
        Ok(())
    }

    fn apply(&self) -> Result<bool, dbus::Error> {
        std::thread::sleep(self.delay);
        let mut outputs = self.outputs.lock().unwrap();
        for output in outputs.iter_mut() {
            output.current = output.desired.clone();
        }
        Ok(true)
    }

    fn undo(&self) -> Result<Vec<String>, dbus::Error> {
        Err(dbus::Error::NoUndo("kein Schnappschuss".to_string()))
    }

    fn reload(&self) -> Result<bool, dbus::Error> {
        Ok(false)
    }

    fn set_lid_policy(&self, _p: &str, _o: bool) -> Result<(), dbus::Error> {
        Ok(())
    }

    fn status(&self) -> dbus::Status {
        dbus::Status {
            manager: "mock".to_string(),
            other_manager: false,
            version: "test".to_string(),
            lid_policy: "suspend".to_string(),
            lid_only_without_external: true,
            workspaces_enabled: true,
        }
    }

    fn list_workspaces(&self) -> Result<Vec<dbus::WorkspaceGroup>, dbus::Error> {
        Ok(vec![dbus::WorkspaceGroup {
            role: "main".to_string(),
            output: "DP-5".to_string(),
            workspaces: vec![dbus::WorkspaceEntry {
                address: "1".to_string(),
                label: "1".to_string(),
                active: true,
                occupied: true,
                windows: 2,
            }],
        }])
    }

    fn focus_workspace(&self, _address: &str) -> Result<bool, dbus::Error> {
        Ok(true)
    }

    fn move_workspace(&self, _address: &str, _monitor: &str) -> Result<bool, dbus::Error> {
        Ok(true)
    }

    fn toggle_special_workspace(&self) -> Result<bool, dbus::Error> {
        Ok(true)
    }

    fn rename_workspace(&self, _address: &str, _name: &str) -> Result<bool, dbus::Error> {
        Ok(true)
    }

    fn set_role(&self, _output: &str, _role: &str) -> Result<bool, dbus::Error> {
        Ok(true)
    }
}

#[test]
fn controller_drives_list_set_and_apply() {
    let bus = session();
    let mock = Arc::new(Mock {
        delay: std::time::Duration::ZERO,
        outputs: std::sync::Mutex::new(vec![dbus::Output {
            name: "DP-5".to_string(),
            description: "LG Electronics 22EA63 0x1".to_string(),
            make: "LG Electronics".to_string(),
            model: "22EA63".to_string(),
            serial: "0x1".to_string(),
            desired: state("1920x1080", 60.0, "0x0"),
            current: state("640x480", 59.94, "0x0"),
        }]),
    });
    let _server = dbus::serve_on(mock.clone(), &bus.address).expect("Server auf dem privaten Bus");

    let client = Client::at(&bus.address).expect("Client verbindet");
    let mut controller = Controller::new(client);
    controller.refresh().expect("ListOutputs");

    let output = controller.output("DP-5").expect("DP-5 fehlt");
    assert_eq!(output.mismatches(), vec!["mode", "refresh"]);

    controller.set_position("DP-5", 1920, 0).expect("SetOutput");
    controller.set_fields("DP-5", &[("scale", zbus::zvariant::OwnedValue::from(1.5))])
        .expect("SetOutput scale");
    controller.apply().expect("Apply");

    controller.refresh().expect("ListOutputs nach Apply");
    let output = controller.output("DP-5").expect("DP-5 fehlt");
    assert_eq!(output.position(), (1920, 0));
    assert_eq!(output.scale(), 1.5);
    assert!(output.mismatches().is_empty(), "Soll und Ist muessen gleich sein");

    let status = controller.status.clone().expect("Status");
    assert_eq!(status.manager, "mock");
    assert_eq!(status.lid_policy, "suspend");
}

#[test]
fn worker_runs_off_the_calling_thread_and_refreshes_after_apply() {
    let bus = session();
    let mock = Arc::new(Mock {
        delay: std::time::Duration::ZERO,
        outputs: std::sync::Mutex::new(vec![dbus::Output {
            name: "DP-5".to_string(),
            description: "LG Electronics 22EA63 0x1".to_string(),
            make: "LG Electronics".to_string(),
            model: "22EA63".to_string(),
            serial: "0x1".to_string(),
            desired: state("1920x1080", 60.0, "0x0"),
            current: state("640x480", 59.94, "0x0"),
        }]),
    });
    let _server = dbus::serve_on(mock, &bus.address).expect("Server auf dem privaten Bus");

    let (tx, events) = worker::spawn(Client::at(&bus.address).expect("Client verbindet"));

    tx.send_blocking(Cmd::Refresh).expect("Befehl");
    match events.recv_blocking().expect("Ereignis") {
        Event::State { outputs, status } => {
            assert_eq!(outputs.len(), 1);
            assert_eq!(outputs[0].mismatches(), vec!["mode", "refresh"]);
            assert!(status.is_some(), "Status kommt mit dem Zustand");
        }
        _ => panic!("auf Refresh folgt State"),
    }
    // Die Workspace-Liste kommt nach dem State (nur lesend, Scope b).
    assert!(matches!(events.recv_blocking().unwrap(), Event::Workspaces(_)));

    tx.send_blocking(Cmd::Apply).expect("Befehl");
    assert!(matches!(events.recv_blocking().unwrap(), Event::Busy(true)));
    match events.recv_blocking().unwrap() {
        Event::State { outputs, .. } => {
            assert!(
                outputs[0].mismatches().is_empty(),
                "der Worker liest nach Apply selbst nach"
            );
        }
        _ => panic!("auf Apply folgt State ohne separates Refresh"),
    }
    assert!(matches!(events.recv_blocking().unwrap(), Event::Workspaces(_)));
    assert!(matches!(
        events.recv_blocking().unwrap(),
        Event::Message(m) if m == "Regeln angewendet"
    ));
    assert!(matches!(events.recv_blocking().unwrap(), Event::Busy(false)));
}

/// Der Worker meldet `Busy` bevor der blockierende Aufruf beginnt: die GUI bekommt sofort
/// Rückmeldung und arbeitet weiter, während shmd antwortet.
#[test]
fn worker_meldet_busy_bevor_apply_laeuft() {
    let bus = session();
    let mock = Arc::new(Mock {
        delay: std::time::Duration::from_millis(400),
        outputs: std::sync::Mutex::new(vec![dbus::Output {
            name: "DP-5".to_string(),
            description: "Mock".to_string(),
            make: "Mock".to_string(),
            model: "Mock".to_string(),
            serial: "0".to_string(),
            desired: state("1920x1080", 60.0, "0x0"),
            current: state("1920x1080", 60.0, "0x0"),
        }]),
    });
    let _server = dbus::serve_on(mock, &bus.address).expect("Server auf dem privaten Bus");
    let (tx, events) = worker::spawn(Client::at(&bus.address).expect("Client verbindet"));

    tx.send_blocking(Cmd::Apply).expect("Befehl");
    let start = std::time::Instant::now();
    assert!(matches!(events.recv_blocking().unwrap(), Event::Busy(true)));
    assert!(
        start.elapsed() < std::time::Duration::from_millis(200),
        "Busy muss kommen, bevor Apply fertig ist (kam nach {:?})",
        start.elapsed()
    );
    // Der Rest kommt nach der Verzögerung nach.
    assert!(matches!(events.recv_blocking().unwrap(), Event::State { .. }));
    assert!(matches!(events.recv_blocking().unwrap(), Event::Workspaces(_)));
    assert!(matches!(events.recv_blocking().unwrap(), Event::Message(_)));
    assert!(matches!(events.recv_blocking().unwrap(), Event::Busy(false)));
}
