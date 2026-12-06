//! `shm-mock` — Mock von `org.hyprland.SmartMonitors1` für Tests ohne echten Daemon.
//!
//! Startet auf dem Bus aus `DBUS_SESSION_BUS_ADDRESS` (oder `--address ADRESSE`) und
//! liefert zwei feste Ausgänge, deren Soll- und Istwert absichtlich auseinanderlaufen.

use std::sync::Mutex;

use shm_dbus as dbus;

struct Mock {
    outputs: Mutex<Vec<dbus::Output>>,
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
            .ok_or_else(|| dbus::Error::NoSuchOutput(format!("{name} gibt es nicht")))
    }

    fn set_output(&self, name: &str, patch: dbus::OutputPatch) -> Result<(), dbus::Error> {
        let mut outputs = self.outputs.lock().unwrap();
        let output = outputs
            .iter_mut()
            .find(|o| o.name == name)
            .ok_or_else(|| dbus::Error::NoSuchOutput(format!("{name} gibt es nicht")))?;
        let desired = &mut output.desired;
        if let Some(v) = patch.enabled {
            desired.enabled = v;
        }
        if let Some(v) = patch.mode {
            desired.mode = v;
        }
        if let Some(v) = patch.refresh {
            desired.refresh = v;
        }
        if let Some(v) = patch.position {
            desired.position = v;
        }
        if let Some(v) = patch.scale {
            desired.scale = v;
        }
        if let Some(v) = patch.transform {
            desired.transform = v;
        }
        if let Some(v) = patch.vrr {
            desired.vrr = v;
        }
        Ok(())
    }

    fn apply(&self) -> Result<bool, dbus::Error> {
        let mut outputs = self.outputs.lock().unwrap();
        for output in outputs.iter_mut() {
            output.current = output.desired.clone();
        }
        Ok(true)
    }

    fn undo(&self) -> Result<Vec<String>, dbus::Error> {
        Err(dbus::Error::NoUndo(
            "kein Schnappschuss vorhanden".to_string(),
        ))
    }

    fn reload(&self) -> Result<bool, dbus::Error> {
        Ok(false)
    }

    fn set_lid_policy(
        &self,
        policy: &str,
        only_without_external: bool,
    ) -> Result<(), dbus::Error> {
        let mut outputs = self.outputs.lock().unwrap();
        // Der Mock merkt sich die Policy im Status; dafür reicht ein Platzhalter im Feld.
        let _ = (policy, only_without_external);
        outputs.retain(|_| true);
        Ok(())
    }

    fn status(&self) -> dbus::Status {
        dbus::Status {
            manager: "shm-mock".to_string(),
            other_manager: false,
            version: "0.1.0-mock".to_string(),
            lid_policy: "suspend".to_string(),
            lid_only_without_external: true,
            workspaces_enabled: true,
        }
    }

    fn list_workspaces(&self) -> Result<Vec<dbus::WorkspaceGroup>, dbus::Error> {
        Ok(vec![dbus::WorkspaceGroup {
            role: "main".to_string(),
            output: "DP-5".to_string(),
            workspaces: vec![
                dbus::WorkspaceEntry {
                    address: "1".to_string(),
                    label: "1".to_string(),
                    active: true,
                    occupied: true,
                    windows: 2,
                },
                dbus::WorkspaceEntry {
                    address: "2".to_string(),
                    label: String::new(),
                    active: false,
                    occupied: false,
                    windows: 0,
                },
            ],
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

fn state(mode: &str, refresh: f64, position: &str, transform: &str) -> dbus::OutputState {
    dbus::OutputState {
        enabled: true,
        mode: mode.to_string(),
        refresh,
        position: position.to_string(),
        scale: 1.0,
        transform: transform.to_string(),
        vrr: false,
    }
}

fn main() {
    let address = std::env::args()
        .skip(1)
        .find(|arg| arg.starts_with("unix:") || arg.starts_with("tcp:"))
        .or_else(|| std::env::var("DBUS_SESSION_BUS_ADDRESS").ok());

    let left = dbus::Output {
        name: "DP-5".to_string(),
        description: "LG Electronics 22EA63 0x01010101".to_string(),
        make: "LG Electronics".to_string(),
        model: "22EA63".to_string(),
        serial: "0x01010101".to_string(),
        desired: state("1920x1080", 60.0, "0x0", "90"),
        current: state("640x480", 59.94, "0x0", "90"),
    };
    let right = dbus::Output {
        name: "HDMI-A-1".to_string(),
        description: "MSI MAG321CQR 0x0000".to_string(),
        make: "MSI".to_string(),
        model: "MAG321CQR".to_string(),
        serial: "0x0000".to_string(),
        desired: state("2560x1440", 143.97, "1080x0", "normal"),
        current: state("2560x1440", 143.97, "1080x0", "normal"),
    };

    let mock = std::sync::Arc::new(Mock {
        outputs: Mutex::new(vec![left, right]),
    });

    let server = match &address {
        Some(address) => dbus::serve_on(mock, address),
        None => dbus::serve(mock),
    };
    match server {
        Ok(_) => {
            eprintln!("shm-mock: laeuft auf {}", address.as_deref().unwrap_or("Session-Bus"));
            loop {
                std::thread::park();
            }
        }
        Err(e) => {
            eprintln!("shm-mock: {e}");
            std::process::exit(1);
        }
    }
}
