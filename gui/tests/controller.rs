//! Der Controller gegen einen Mock auf einem eigenen Bus — derselbe Pfad, den die
//! Knöpfe der GUI auslösen.

use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use shm_dbus as dbus;
use shm_gui::core::Controller;
use shm_gui::dbus::Client;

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

    fn apply(&self) -> Result<(), dbus::Error> {
        let mut outputs = self.outputs.lock().unwrap();
        for output in outputs.iter_mut() {
            output.current = output.desired.clone();
        }
        Ok(())
    }

    fn reload(&self) -> Result<(), dbus::Error> {
        Ok(())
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
        }
    }
}

#[test]
fn controller_drives_list_set_and_apply() {
    let bus = session();
    let mock = Arc::new(Mock {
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
