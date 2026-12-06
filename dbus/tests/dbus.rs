//! Tests gegen einen privaten `dbus-daemon` — nie gegen den echten Session-Bus.

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use shm_dbus::{
    Backend, Client, Error, Output, OutputPatch, OutputState, Status, WorkspaceEntry,
    WorkspaceGroup, serve_on,
};
use zbus::blocking::Proxy;
use zbus::blocking::proxy::SignalIterator;
use zbus::zvariant::{OwnedValue, Value};

const BUS_CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

static BUS_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Ein eigener `dbus-daemon`, der mit dem Test endet.
struct PrivateBus {
    child: Child,
    address: String,
    dir: std::path::PathBuf,
}

impl PrivateBus {
    fn start() -> PrivateBus {
        let dir = std::env::temp_dir().join(format!(
            "shm-dbus-test-{}-{}",
            std::process::id(),
            BUS_COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config = dir.join("bus.conf");
        std::fs::write(&config, BUS_CONFIG).expect("write bus.conf");
        let stderr = std::fs::File::create(dir.join("daemon.stderr")).expect("stderr file");
        let mut child = Command::new("dbus-daemon")
            .arg("--config-file")
            .arg(&config)
            .arg("--print-address")
            .arg("--nofork")
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr))
            .spawn()
            .expect("dbus-daemon must be installed");
        let mut address = String::new();
        BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut address)
            .expect("read bus address");
        let address = address.trim().to_string();
        assert!(
            !address.is_empty(),
            "dbus-daemon printed no address: {}",
            std::fs::read_to_string(dir.join("daemon.stderr")).unwrap_or_default()
        );
        PrivateBus { child, address, dir }
    }

    /// Proxy für Prüfungen auf Wire-Ebene (Fehlernamen, Wörterbuchform).
    fn raw_proxy(&self) -> Proxy<'static> {
        let conn = zbus::blocking::connection::Builder::address(self.address.as_str())
            .expect("bus address")
            .build()
            .expect("connect to private bus");
        Proxy::new_owned(
            conn,
            shm_dbus::BUS_NAME,
            shm_dbus::OBJECT_PATH,
            shm_dbus::INTERFACE_NAME,
        )
        .expect("proxy")
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Call {
    ListOutputs,
    GetOutput(String),
    SetOutput(String, OutputPatch),
    Apply,
    Undo,
    Reload,
    SetLidPolicy(String, bool),
    ListWorkspaces,
    FocusWorkspace(String),
    MoveWorkspace(String, String),
    ToggleSpecialWorkspace,
    RenameWorkspace(String, String),
    SetRole(String, String),
}

struct Mock {
    outputs: Mutex<Vec<Output>>,
    calls: Mutex<Vec<Call>>,
    status: Status,
    undo: Vec<String>,
    workspaces: Mutex<Vec<WorkspaceGroup>>,
    /// Die Config, ueber die `set_role` laeuft — als Text, damit der Test den
    /// Kandidaten vor dem Schreiben echt parsen kann (wie der Daemon, Blocker c).
    config: Mutex<String>,
}

impl Mock {
    fn new() -> Arc<Mock> {
        Self::with_undo(vec!["DP-5: enabled=true mode=1920x1080".to_string()])
    }

    /// Der Mock mit aktivierter Workspace-Steuerung.
    fn with_workspaces(enabled: bool) -> Arc<Mock> {
        Arc::new(Mock {
            outputs: Mutex::new(fixture()),
            calls: Mutex::new(Vec::new()),
            undo: vec!["DP-5: enabled=true mode=1920x1080".to_string()],
            status: Status {
                manager: "shmd".into(),
                other_manager: false,
                version: "0.1.0".into(),
                lid_policy: "suspend".into(),
                lid_only_without_external: true,
                workspaces_enabled: enabled,
            },
            workspaces: Mutex::new(fixture_workspaces()),
            config: Mutex::new(fixture_config()),
        })
    }

    fn with_undo(undo: Vec<String>) -> Arc<Mock> {
        Arc::new(Mock {
            outputs: Mutex::new(fixture()),
            calls: Mutex::new(Vec::new()),
            undo,
            status: Status {
                manager: "shmd".into(),
                other_manager: false,
                version: "0.1.0".into(),
                lid_policy: "suspend".into(),
                lid_only_without_external: true,
                workspaces_enabled: false,
            },
            workspaces: Mutex::new(fixture_workspaces()),
            config: Mutex::new(fixture_config()),
        })
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }
}

impl Backend for Mock {
    fn list_outputs(&self) -> Result<Vec<Output>, Error> {
        self.calls.lock().unwrap().push(Call::ListOutputs);
        Ok(self.outputs.lock().unwrap().clone())
    }

    fn get_output(&self, name: &str) -> Result<Output, Error> {
        self.calls.lock().unwrap().push(Call::GetOutput(name.into()));
        self.outputs
            .lock()
            .unwrap()
            .iter()
            .find(|o| o.name == name)
            .cloned()
            .ok_or_else(|| Error::NoSuchOutput(format!("no output '{name}'")))
    }

    fn set_output(&self, name: &str, patch: OutputPatch) -> Result<(), Error> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::SetOutput(name.into(), patch.clone()));
        let mut outputs = self.outputs.lock().unwrap();
        let output = outputs
            .iter_mut()
            .find(|o| o.name == name)
            .ok_or_else(|| Error::NoSuchOutput(format!("no output '{name}'")))?;
        if let Some(v) = patch.enabled {
            output.desired.enabled = v;
        }
        if let Some(v) = &patch.mode {
            output.desired.mode = v.clone();
        }
        if let Some(v) = patch.refresh {
            output.desired.refresh = v;
        }
        if let Some(v) = &patch.position {
            output.desired.position = v.clone();
        }
        if let Some(v) = patch.scale {
            output.desired.scale = v;
        }
        if let Some(v) = &patch.transform {
            output.desired.transform = v.clone();
        }
        if let Some(v) = patch.vrr {
            output.desired.vrr = v;
        }
        Ok(())
    }

    fn apply(&self) -> Result<bool, Error> {
        self.calls.lock().unwrap().push(Call::Apply);
        Ok(true)
    }

    fn undo(&self) -> Result<Vec<String>, Error> {
        self.calls.lock().unwrap().push(Call::Undo);
        if self.undo.is_empty() {
            return Err(Error::NoUndo("kein Schnappschuss".into()));
        }
        Ok(self.undo.clone())
    }

    fn reload(&self) -> Result<bool, Error> {
        self.calls.lock().unwrap().push(Call::Reload);
        Ok(true)
    }

    fn set_lid_policy(&self, policy: &str, only_without_external: bool) -> Result<(), Error> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::SetLidPolicy(policy.into(), only_without_external));
        Ok(())
    }

    fn status(&self) -> Status {
        self.status.clone()
    }

    fn list_workspaces(&self) -> Result<Vec<WorkspaceGroup>, Error> {
        self.calls.lock().unwrap().push(Call::ListWorkspaces);
        Ok(self.workspaces.lock().unwrap().clone())
    }

    fn focus_workspace(&self, address: &str) -> Result<bool, Error> {
        self.calls.lock().unwrap().push(Call::FocusWorkspace(address.into()));
        Ok(true)
    }

    fn move_workspace(&self, address: &str, monitor: &str) -> Result<bool, Error> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::MoveWorkspace(address.into(), monitor.into()));
        Ok(true)
    }

    fn toggle_special_workspace(&self) -> Result<bool, Error> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::ToggleSpecialWorkspace);
        Ok(true)
    }

    fn rename_workspace(&self, address: &str, name: &str) -> Result<bool, Error> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::RenameWorkspace(address.into(), name.into()));
        Ok(true)
    }

    fn set_role(&self, output: &str, role: &str) -> Result<bool, Error> {
        self.calls
            .lock()
            .unwrap()
            .push(Call::SetRole(output.into(), role.into()));
        // Der Daemon-Pfad, so weit der Mock ihn bilden kann: Kandidat bauen, **echten**
        // Parse fahren (Blocker c), dann erst schreiben. So faellt ein doppeltes Key
        // (`role= role = "right"`) im Test auf, bevor es die Platte erreicht.
        // Leere Rolle = entfernen (wie der Daemon: die `role`-Zeile geht weg).
        let candidate = if role.is_empty() {
            remove_role_candidate(&self.config.lock().unwrap(), output)
        } else {
            build_role_candidate(&self.config.lock().unwrap(), output, role)
        }
        .map_err(Error::Failed)?;
        // Der echte Parse ist das Gate: ein doppeltes Key faellt hier auf.
        parse_toml(&candidate)?;
        *self.config.lock().unwrap() = candidate;
        Ok(true)
    }
}


/// Die Config, ueber die der Mock `set_role` laufen laesst. Sie hat einen Head mit
/// Identitaet und einer `role`-Zeile — so kann der Test setzen, aendern und entfernen.
fn fixture_config() -> String {
    "[[output]]\nname = \"DP-5\"\nmake = \"LG Electronics\"\nmodel = \"22EA63\"\nrole = \"left\"\n".to_string()
}

/// Der Text-Edit, den der Daemon in `set_output_role_text` macht: die `role`-Zeile der
/// ersten passenden Regel ersetzen (oder ergaenzen), Zeilenenden-Kommentar bleibt.
/// Ohne Passung: Fehler, wie der Daemon.
fn build_role_candidate(config: &str, output: &str, role: &str) -> Result<String, String> {
    let mut lines: Vec<String> = config.lines().map(str::to_string).collect();
    let head = output;
    // Erste [[output]]-Regel mit passendem `name` finden (der Mock kennt nur `name`).
    let mut block_start = None;
    let mut block_end = lines.len();
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == "[[output]]" {
            block_start = Some(i);
            continue;
        }
        if block_start.is_some() && line.trim_start().starts_with('[') {
            block_end = i;
            break;
        }
    }
    let start = block_start.expect("Test-Config hat eine [[output]]-Regel");
    // Der Mock matcht nur ueber `name` (genug fuer den Test). Passt kein Kopf, ist
    // das ein Fehler (wie der Daemon: „keine Regel fuer diesen Ausgang") — kein
    // Panic, damit der zbus-Handler nicht haengt.
    let name_line = lines[start..block_end]
        .iter()
        .find(|l| l.trim_start().starts_with("name"))
        .and_then(|l| l.split_once('='))
        .map(|(_, v)| v.trim().trim_matches('"').to_string());
    if name_line.as_deref() != Some(head) {
        return Err(format!("keine Regel fuer {head:?}"));
    }
    let entry = format!("role = \"{role}\"");
    match lines[start..block_end]
        .iter()
        .position(|l| l.trim_start().starts_with("role"))
    {
        Some(offset) => {
            // Nur den Wert ersetzen — Zeilenenden-Kommentar bleibt.
            let line = &lines[start + offset];
            let (_, rest) = line.split_once('=').expect("role-Zeile");
            let comment = match rest.find('#') {
                Some(i) => format!("  {}", &rest[i..]),
                None => String::new(),
            };
            lines[start + offset] = format!("role = \"{role}\"{comment}");
        }
        None => lines.insert(block_end, entry),
    };
    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

/// Entfernt die `role`-Zeile der ersten passenden Regel — der Rueckgaengig auf
/// „automatisch". Ohne Passung: Fehler, wie der Daemon.
fn remove_role_candidate(config: &str, output: &str) -> Result<String, String> {
    let mut lines: Vec<String> = config.lines().map(str::to_string).collect();
    let mut block_start = None;
    let mut block_end = lines.len();
    for (i, line) in lines.iter().enumerate() {
        if line.trim() == "[[output]]" {
            block_start = Some(i);
            continue;
        }
        if block_start.is_some() && line.trim_start().starts_with('[') {
            block_end = i;
            break;
        }
    }
    let start = block_start.expect("Test-Config hat eine [[output]]-Regel");
    let name_line = lines[start..block_end]
        .iter()
        .find(|l| l.trim_start().starts_with("name"))
        .and_then(|l| l.split_once('='))
        .map(|(_, v)| v.trim().trim_matches('"').to_string());
    if name_line.as_deref() != Some(output) {
        return Err(format!("keine Regel fuer {output:?}"));
    }
    match lines[start..block_end]
        .iter()
        .position(|l| l.trim_start().starts_with("role"))
    {
        Some(offset) => {
            lines.remove(start + offset);
        }
        None => return Err("keine Rolle gesetzt — nichts zu entfernen".to_string()),
    };
    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

/// Echter TOML-Parse (wie der Daemon in `with_config_lock`). Ein Fehler ist ein
/// `Error::Failed` — so meldet er sich auch ueber den D-Bus-Weg. `toml::Table`
/// kann `[[output]]` als Array-of-Tables halten (im Gegensatz zu `toml::Value`).
fn parse_toml(text: &str) -> Result<toml::Table, Error> {
    toml::from_str(text).map_err(|e| Error::Failed(format!("TOML-Parse: {e}")))
}

/// `DP-5` will Position `0x0`, Transformation `90` und 60 Hz, real anliegend sind
/// `0x1`, `normal` und 59,94 Hz — damit Soll und Ist unterscheidbar bleiben.
fn fixture() -> Vec<Output> {
    vec![
        Output {
            name: "DP-5".into(),
            description: "LG Electronics 22EA63 0x01010101".into(),
            make: "LG Electronics".into(),
            model: "22EA63".into(),
            serial: "0x01010101".into(),
            desired: OutputState {
                enabled: true,
                mode: "1920x1080".into(),
                refresh: 60.0,
                position: "0x0".into(),
                scale: 1.0,
                transform: "90".into(),
                vrr: false,
            },
            current: OutputState {
                enabled: true,
                mode: "1920x1080".into(),
                refresh: 59.94,
                position: "0x1".into(),
                scale: 1.0,
                transform: "normal".into(),
                vrr: false,
            },
        },
        Output {
            name: "eDP-1".into(),
            description: "Chimei Innolux Corporation 0x1404 0x00000000".into(),
            make: "Chimei Innolux Corporation".into(),
            model: "0x1404".into(),
            serial: "0x00000000".into(),
            desired: OutputState {
                enabled: true,
                mode: "1920x1080".into(),
                refresh: 60.0,
                position: "4720x0".into(),
                scale: 1.0,
                transform: "normal".into(),
                vrr: false,
            },
            current: OutputState {
                enabled: true,
                mode: "1920x1080".into(),
                refresh: 60.0,
                position: "4720x0".into(),
                scale: 1.0,
                transform: "normal".into(),
                vrr: false,
            },
        },
    ]
}

/// Zwei Gruppen: `main` auf DP-5 mit zwei Workspaces, `left` auf eDP-1 ohne.
/// Die Reihenfolge ist `main`, `left` — so liefert sie der Daemon (Blocker g).
fn fixture_workspaces() -> Vec<WorkspaceGroup> {
    vec![
        WorkspaceGroup {
            role: "main".into(),
            output: "DP-5".into(),
            workspaces: vec![
                WorkspaceEntry {
                    address: "1".into(),
                    label: "1".into(),
                    active: true,
                    occupied: true,
                    windows: 2,
                },
                WorkspaceEntry {
                    address: "2".into(),
                    label: String::new(),
                    active: false,
                    occupied: false,
                    windows: 0,
                },
            ],
        },
        WorkspaceGroup {
            role: "left".into(),
            output: "eDP-1".into(),
            workspaces: vec![],
        },
    ]
}

type Dict = HashMap<String, OwnedValue>;

fn method_error_name(err: &zbus::Error) -> String {
    match err {
        zbus::Error::MethodError(name, ..) => name.as_str().to_string(),
        other => panic!("expected a method error, got {other:?}"),
    }
}

/// Werte in `a{sv}` kommen als Variante (`v`) oder direkt — beides prüfen wir.
fn unwrap_variant<'a, 'v>(mut value: &'a Value<'v>) -> &'a Value<'v> {
    while let Value::Value(v) = value {
        value = v;
    }
    value
}

fn raw_str(dict: &Dict, key: &str) -> String {
    match unwrap_variant(dict.get(key).unwrap_or_else(|| panic!("field '{key}' missing"))) {
        Value::Str(s) => s.to_string(),
        other => panic!("field '{key}' is not a string: {other:?}"),
    }
}

fn raw_dict(dict: &Dict, key: &str) -> Dict {
    match unwrap_variant(dict.get(key).unwrap_or_else(|| panic!("field '{key}' missing"))) {
        Value::Dict(d) => d
            .iter()
            .map(|(k, v)| {
                let Value::Str(k) = k else { panic!("non-string key") };
                (k.to_string(), OwnedValue::try_from(v.clone()).expect("owned"))
            })
            .collect(),
        other => panic!("field '{key}' is not a dict: {other:?}"),
    }
}

/// Wartet höchstens 5 s auf das nächste Signal des Stroms.
fn assert_signal(iter: SignalIterator<'static>, what: &str) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut iter = iter;
        let _ = tx.send(iter.next().is_some());
    });
    assert!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap_or(false),
        "signal {what} did not arrive"
    );
}

#[test]
fn list_outputs_returns_mock_data() {
    let bus = PrivateBus::start();
    let backend = Mock::new();
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    assert_eq!(client.list_outputs().expect("ListOutputs"), fixture());
}

#[test]
fn list_outputs_carries_every_contract_field() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");

    let raw: Vec<Dict> = bus
        .raw_proxy()
        .call("ListOutputs", &())
        .expect("ListOutputs");
    assert_eq!(raw.len(), 2);
    let keys: BTreeSet<&str> = raw[0].keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "current",
            "description",
            "enabled",
            "make",
            "mode",
            "model",
            "name",
            "position",
            "refresh",
            "scale",
            "serial",
            "transform",
            "vrr",
        ])
    );
}

#[test]
fn get_output_returns_one_output() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    assert_eq!(client.get_output("eDP-1").expect("GetOutput"), fixture()[1]);
}

#[test]
fn unknown_output_is_no_such_output() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    assert!(matches!(
        client.get_output("HDMI-A-9"),
        Err(Error::NoSuchOutput(_))
    ));

    let err = bus
        .raw_proxy()
        .call::<_, _, Dict>("GetOutput", &("HDMI-A-9",))
        .expect_err("unknown output must fail");
    assert_eq!(
        method_error_name(&err),
        "org.hyprland.SmartMonitors1.Error.NoSuchOutput"
    );
}

#[test]
fn unknown_field_is_invalid_args() {
    let bus = PrivateBus::start();
    let backend = Mock::new();
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");

    let mut fields = Dict::new();
    fields.insert("bogus".into(), OwnedValue::from(true));
    let err = bus
        .raw_proxy()
        .call::<_, _, ()>("SetOutput", &("DP-5", fields))
        .expect_err("unknown field must fail");

    assert_eq!(
        method_error_name(&err),
        "org.freedesktop.DBus.Error.InvalidArgs"
    );
    assert_eq!(backend.calls(), Vec::new(), "backend must not be called");
}

#[test]
fn set_output_passes_only_the_given_fields() {
    let bus = PrivateBus::start();
    let backend = Mock::new();
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    let patch = OutputPatch {
        position: Some("1080x0".into()),
        vrr: Some(true),
        ..Default::default()
    };
    client.set_output("DP-5", &patch).expect("SetOutput");

    assert_eq!(
        backend.calls(),
        vec![Call::SetOutput("DP-5".into(), patch)]
    );
    // Config bleibt unberührt: nur der Sollwert dieses Aufrufs ist gesetzt.
    assert_eq!(client.get_output("DP-5").expect("GetOutput").desired.position, "1080x0");
    assert!(matches!(
        client.set_output("HDMI-A-9", &OutputPatch::default()),
        Err(Error::NoSuchOutput(_))
    ));
}

#[test]
fn apply_reload_and_lid_policy_reach_the_backend() {
    let bus = PrivateBus::start();
    let backend = Mock::new();
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    assert!(client.apply().expect("Apply"));
    assert!(client.reload().expect("Reload"));
    client.set_lid_policy("suspend", true).expect("SetLidPolicy");

    assert_eq!(
        backend.calls(),
        vec![
            Call::Apply,
            Call::Reload,
            Call::SetLidPolicy("suspend".into(), true),
        ]
    );
}

#[test]
fn undo_returns_the_restored_lines() {
    let bus = PrivateBus::start();
    let backend = Mock::new();
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    assert_eq!(
        client.undo().expect("Undo"),
        vec!["DP-5: enabled=true mode=1920x1080".to_string()]
    );
    assert_eq!(backend.calls(), vec![Call::Undo]);
}

#[test]
fn undo_without_snapshot_is_the_no_undo_error() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::with_undo(vec![]), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    assert!(matches!(client.undo(), Err(Error::NoUndo(_))));

    let err = bus
        .raw_proxy()
        .call::<_, _, Vec<String>>("Undo", &())
        .expect_err("undo without snapshot must fail");
    assert_eq!(
        method_error_name(&err),
        "org.hyprland.SmartMonitors1.Error.NoUndo"
    );
}

#[test]
fn get_status_returns_the_contract_dict() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    assert_eq!(
        client.status().expect("GetStatus"),
        Status {
            manager: "shmd".into(),
            other_manager: false,
            version: "0.1.0".into(),
            lid_policy: "suspend".into(),
            lid_only_without_external: true,
            workspaces_enabled: false,
        }
    );

    let raw: Dict = bus.raw_proxy().call("GetStatus", &()).expect("GetStatus");
    assert_eq!(raw_str(&raw, "manager"), "shmd");
    assert_eq!(raw_str(&raw, "version"), "0.1.0");
    // `workspacesEnabled` ist optional (Blocker h) — der 0.5.0-Daemon kennt es nicht;
    // ein fehlendes Feld dekodiert als `false`, ohne den Aufruf scheitern zu lassen.
    assert!(
        raw.contains_key("workspacesEnabled"),
        "GetStatus nennt den Schalter"
    );
}

#[test]
fn apply_and_set_output_emit_outputs_changed() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    let from_apply = client.outputs_changed().expect("subscribe");
    client.apply().expect("Apply");
    assert_signal(from_apply, "OutputsChanged");

    let from_set = client.outputs_changed().expect("subscribe");
    client
        .set_output("DP-5", &OutputPatch::default())
        .expect("SetOutput");
    assert_signal(from_set, "OutputsChanged");
}

#[test]
fn daemon_can_emit_outputs_changed_itself() {
    let bus = PrivateBus::start();
    let server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    let signals = client.outputs_changed().expect("subscribe");
    server.emit_outputs_changed().expect("emit");
    assert_signal(signals, "OutputsChanged");
}

#[test]
fn reload_and_lid_policy_emit_config_changed() {
    let bus = PrivateBus::start();
    let server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    let from_reload = client.config_changed().expect("subscribe");
    client.reload().expect("Reload");
    assert_signal(from_reload, "ConfigChanged");

    let from_lid = client.config_changed().expect("subscribe");
    client.set_lid_policy("ignore", false).expect("SetLidPolicy");
    assert_signal(from_lid, "ConfigChanged");

    let from_daemon = client.config_changed().expect("subscribe");
    server.emit_config_changed().expect("emit");
    assert_signal(from_daemon, "ConfigChanged");
}

#[test]
fn desired_and_current_travel_separately() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    let output = client.get_output("DP-5").expect("GetOutput");
    assert_eq!(output.desired.position, "0x0");
    assert_eq!(output.desired.transform, "90");
    assert_eq!(output.desired.refresh, 60.0);
    assert_eq!(output.current.position, "0x1");
    assert_eq!(output.current.transform, "normal");
    assert_eq!(output.current.refresh, 59.94);

    // Wire: die Sollwerte liegen flach, die Istwerte unter `current`.
    let raw: Dict = bus
        .raw_proxy()
        .call("GetOutput", &("DP-5",))
        .expect("GetOutput");
    assert_eq!(raw_str(&raw, "position"), "0x0");
    assert_eq!(raw_str(&raw, "transform"), "90");
    let current = raw_dict(&raw, "current");
    assert_eq!(raw_str(&current, "position"), "0x1");
    assert_eq!(raw_str(&current, "transform"), "normal");
}

#[test]
fn introspection_lists_the_contract_members() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");

    let conn = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .expect("bus address")
        .build()
        .expect("connect");
    let xml: String = Proxy::new_owned(
        conn,
        shm_dbus::BUS_NAME,
        shm_dbus::OBJECT_PATH,
        "org.freedesktop.DBus.Introspectable",
    )
    .expect("proxy")
    .call("Introspect", &())
    .expect("Introspect");

    for member in [
        "ListOutputs",
        "GetOutput",
        "SetOutput",
        "Apply",
        "Undo",
        "Reload",
        "SetLidPolicy",
        "GetStatus",
        "ListWorkspaces",
        "FocusWorkspace",
        "MoveWorkspace",
        "ToggleSpecialWorkspace",
        "RenameWorkspace",
        "SetRole",
        "OutputsChanged",
        "ConfigChanged",
    ] {
        assert!(
            xml.contains(&format!("name=\"{member}\"")),
            "{member} fehlt in der Introspection:\n{xml}"
        );
    }
    assert!(xml.contains(shm_dbus::INTERFACE_NAME));
    // Blocker f: `check_enabled` ist eine freie Funktion, keine Methode — sie darf
    // nicht als `CheckEnabled` in der Introspection tauchen.
    assert!(
        !xml.contains("CheckEnabled"),
        "check_enabled ist keine Methode:\n{xml}"
    );
}

#[test]
fn workspace_methods_without_the_switch_are_the_not_enabled_error() {
    let bus = PrivateBus::start();
    // Der Mock hat `workspaces_enabled = false` — jede Workspace-Methode muss
    // mit `NotEnabled` antworten, ohne das Backend zu fragen.
    let backend = Mock::new();
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");

    // Jede Methode mit ihren Argumenten — die Form passt zum Server (z. B. `FocusWorkspace(u32)`).
    let err = bus
        .raw_proxy()
        .call::<_, _, OwnedValue>("ListWorkspaces", &())
        .expect_err("ohne Schalter muss die Methode scheitern");
    assert_eq!(
        method_error_name(&err),
        "org.hyprland.SmartMonitors1.Error.NotEnabled",
        "{err}"
    );
    let err = bus
        .raw_proxy()
        .call::<_, _, OwnedValue>("FocusWorkspace", &("11",))
        .expect_err("ohne Schalter muss die Methode scheitern");
    assert_eq!(
        method_error_name(&err),
        "org.hyprland.SmartMonitors1.Error.NotEnabled",
        "{err}"
    );
    let err = bus
        .raw_proxy()
        .call::<_, _, OwnedValue>("MoveWorkspace", &("11", "eDP-1"))
        .expect_err("ohne Schalter muss die Methode scheitern");
    assert_eq!(
        method_error_name(&err),
        "org.hyprland.SmartMonitors1.Error.NotEnabled",
        "{err}"
    );
    let err = bus
        .raw_proxy()
        .call::<_, _, OwnedValue>("ToggleSpecialWorkspace", &())
        .expect_err("ohne Schalter muss die Methode scheitern");
    assert_eq!(
        method_error_name(&err),
        "org.hyprland.SmartMonitors1.Error.NotEnabled",
        "{err}"
    );
    let err = bus
        .raw_proxy()
        .call::<_, _, OwnedValue>("RenameWorkspace", &("11", "x"))
        .expect_err("ohne Schalter muss die Methode scheitern");
    assert_eq!(
        method_error_name(&err),
        "org.hyprland.SmartMonitors1.Error.NotEnabled",
        "{err}"
    );
    let err = bus
        .raw_proxy()
        .call::<_, _, OwnedValue>("SetRole", &("DP-5", "left"))
        .expect_err("ohne Schalter muss die Methode scheitern");
    assert_eq!(
        method_error_name(&err),
        "org.hyprland.SmartMonitors1.Error.NotEnabled",
        "{err}"
    );
    assert!(
        backend.calls().is_empty(),
        "das Backend darf nicht gefragt werden: {:?}",
        backend.calls()
    );
}

#[test]
fn list_workspaces_round_trips_the_groups() {
    let bus = PrivateBus::start();
    let backend = Mock::with_workspaces(true);
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    // Die Decodierung sortiert die Gruppen nach `order` — main bleibt vor left.
    let groups = client.list_workspaces().expect("ListWorkspaces");
    assert_eq!(groups, fixture_workspaces());
    // Wire: Rolle -> {output, order, workspaces: av}.
    let raw: Dict = bus.raw_proxy().call("ListWorkspaces", &()).expect("ListWorkspaces");
    assert_eq!(raw.len(), 2);
    let main = raw_dict(&raw, "main");
    assert_eq!(raw_str(&main, "output"), "DP-5");
    // `order` traegt die Anzeigereihenfolge (Blocker g).
    let order = main.get("order").map(|v| match unwrap_variant(v) {
        Value::U32(n) => *n,
        other => panic!("order ist keine Zahl: {other:?}"),
    });
    assert_eq!(order, Some(0), "main hat order 0");
    let list = match main.get("workspaces") {
        Some(v) => match unwrap_variant(v) {
            Value::Array(a) => a,
            other => panic!("workspaces ist keine Liste: {other:?}"),
        },
        None => panic!("workspaces fehlt"),
    };
    assert_eq!(list.len(), 2);
    let first = match unwrap_variant(&list[0]) {
        Value::Dict(d) => d,
        other => panic!("Erster Workspace ist kein Dict: {other:?}"),
    };
    let first = first
        .iter()
        .map(|(k, v)| {
            let Value::Str(k) = k else { panic!("non-string key") };
            (k.to_string(), OwnedValue::try_from(v.clone()).expect("owned"))
        })
        .collect::<Dict>();
    assert_eq!(raw_str(&first, "address"), "1");
    assert_eq!(raw_str(&first, "label"), "1");
    let windows = first.get("windows").map(|v| match unwrap_variant(v) {
        Value::U32(n) => *n,
        other => panic!("windows ist keine Zahl: {other:?}"),
    });
    assert_eq!(windows, Some(2));
}

#[test]
fn workspace_actions_reach_the_backend() {
    let bus = PrivateBus::start();
    let backend = Mock::with_workspaces(true);
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    // Adresse, nicht Nummer: benannte Workspaces haben keine Hyprland-ID.
    assert!(client.focus_workspace("11").expect("FocusWorkspace"));
    assert!(client.move_workspace("11", "eDP-1").expect("MoveWorkspace"));
    assert!(client.toggle_special_workspace().expect("ToggleSpecialWorkspace"));
    assert!(client.rename_workspace("11", "Arbeit").expect("RenameWorkspace"));
    assert!(client.set_role("DP-5", "left").expect("SetRole"));

    assert_eq!(
        backend.calls(),
        vec![
            Call::FocusWorkspace("11".into()),
            Call::MoveWorkspace("11".into(), "eDP-1".into()),
            Call::ToggleSpecialWorkspace,
            Call::RenameWorkspace("11".into(), "Arbeit".into()),
            Call::SetRole("DP-5".into(), "left".into()),
        ]
    );
}

#[test]
fn set_role_reports_success_even_when_the_reconcile_applies_nothing() {
    let bus = PrivateBus::start();
    let backend = Mock::with_workspaces(true);
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    // Der Live-Befund: die Rolle wird gesetzt, aber der Reconcile hat nichts
    // anzuwenden (`applied = false`) — SetRole darf das nicht als `false` melden.
    // Der Mock antwortet wie der Daemon-Pfad: der Rueckgabewert ist die durchgefuehrte
    // Rollaenderung, unabhaengig vom Reconcile-Ergebnis.
    assert!(
        client.set_role("DP-5", "left").expect("SetRole"),
        "SetRole meldet Erfolg auch ohne angewandte Ausgangsaenderung"
    );
    assert_eq!(backend.calls(), vec![Call::SetRole("DP-5".into(), "left".into())]);
}

#[test]
fn set_role_round_trips_set_change_and_remove() {
    // Der Live-Weg, der bisher blind war: Rolle NEU setzen, dann AENDERN, dann
    // entfernen. Jeder Kandidat wird vor dem Schreiben echt geparst (Blocker c) —
    // ein doppeltes Key (`role= role = "right"`) faellt hier auf.
    let bus = PrivateBus::start();
    let backend = Mock::with_workspaces(true);
    let _server = serve_on(backend.clone(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    // 1. Setzen: ausganglich `left`, auf `right` aendern — der Ersetzungs-Zweig.
    assert!(client.set_role("DP-5", "right").expect("SetRole"));
    assert_eq!(role_of(&backend, "DP-5"), Some("right".to_string()));

    // 2. Nochmal aendern: `right` -> `main`. Genau eine role-Zeile.
    assert!(client.set_role("DP-5", "main").expect("SetRole"));
    assert_eq!(role_of(&backend, "DP-5"), Some("main".to_string()));
    let config = backend.config.lock().unwrap().clone();
    assert_eq!(config.lines().filter(|l| l.trim_start().starts_with("role")).count(), 1, "{config}");

    // 3. Entfernen (leere Rolle): die role-Zeile geht weg, Config bleibt gueltig.
    assert!(client.set_role("DP-5", "").expect("SetRole"));
    assert_eq!(role_of(&backend, "DP-5"), None);
    let config = backend.config.lock().unwrap().clone();
    assert!(!config.contains("role"), "{config}");
    parse_toml(&config).expect("Config nach Remove ist gueltig");
}

/// Lies die `role`-Zeile von `output` aus der Mock-Config — `None`, wenn weg.
fn role_of(backend: &Mock, _output: &str) -> Option<String> {
    let config = backend.config.lock().unwrap().clone();
    config
        .lines()
        .find(|l| l.trim_start().starts_with("role"))
        .and_then(|l| l.split_once('='))
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
}

#[test]
fn list_workspaces_needs_the_switch_and_says_so() {
    let bus = PrivateBus::start();
    let _server = serve_on(Mock::new(), &bus.address).expect("serve on private bus");
    let client = Client::at(&bus.address).expect("client");

    let err = client.list_workspaces().expect_err("ohne Schalter");
    assert!(matches!(err, Error::NotEnabled(_)));
    assert_eq!(
        err.to_string(),
        "org.hyprland.SmartMonitors1.Error.NotEnabled: \
         Workspaces-Steuerung ist nicht aktiviert (workspaces.enabled = true setzen)"
    );
}
