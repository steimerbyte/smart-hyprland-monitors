//! Hyprland-IPC: Anfragen ueber `.socket.sock`, Events ueber `.socket2.sock`.
//!
//! Event-Namen in Hyprland 0.57.2 (im Binary geprueft): `monitoradded`,
//! `monitoraddedv2`, `monitorremoved`, `monitorremovedv2`, `focusedmon`,
//! `focusedmonv2`. Ein `dpms`-Event gibt es in dieser Version nicht — DPMS steht nur
//! als `dpmsStatus` in `j/monitors`. Der Parser nimmt `dpms` trotzdem an, damit ein
//! kuenftiges Hyprland nichts Neues braucht.

use serde::Deserialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize)]
pub struct MonitorInfo {
    pub id: i32,
    pub name: String,
    #[serde(default)]
    pub make: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub serial: String,
    #[serde(default)]
    pub description: String,
    pub width: i32,
    pub height: i32,
    #[serde(rename = "refreshRate")]
    pub refresh_rate: f64,
    pub x: i32,
    pub y: i32,
    pub transform: u32,
    pub scale: f64,
    pub disabled: bool,
    #[serde(default)]
    pub vrr: bool,
    #[serde(rename = "dpmsStatus", default = "dpms_on")]
    pub dpms: bool,
    #[serde(rename = "availableModes", default)]
    pub available_modes: Vec<String>,
    /// Trägt der Ausgang Tastatur-/Zeigerfokus? (Workspace-Ansicht: `focused_output_only`)
    #[serde(default)]
    pub focused: bool,
    /// Der aktive Workspace des Ausgangs. Fehlt er (ausgeschalteter Ausgang), ist er `None`.
    #[serde(rename = "activeWorkspace", default)]
    pub active_workspace: Option<ActiveWorkspace>,
}

/// Der aktive Workspace eines Ausgangs (`j/monitors[].activeWorkspace`).
/// Ein Special-Workspace hat kein `id` — deshalb ist es optional.
#[derive(Debug, Clone, Deserialize)]
pub struct ActiveWorkspace {
    #[serde(default)]
    pub id: Option<i32>,
    #[serde(default)]
    pub name: String,
    /// Die Adresse (`addressableName()`) — auch bei umbenannten Workspaces die
    /// verlässliche Kennung, im Gegensatz zu `name` (displayName).
    #[serde(default)]
    pub address: String,
}

/// Fehlt `dpmsStatus` (künftiges Hyprland), gilt der Ausgang als **an** — ein fehlendes Feld
/// darf B3 nicht aufhalten, sonst fiele der Restore still aus.
fn dpms_on() -> bool {
    true
}

impl MonitorInfo {
    /// Modus als `"1920x1080"`, Bildwiederholrate in mHz.
    pub fn mode_mhz(&self) -> i32 {
        (self.refresh_rate * 1000.0).round() as i32
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct ClientInfo {
    pub monitor: i32,
    #[serde(default)]
    pub class: String,
}

/// Ein Workspace, wie ihn Hyprland meldet (`j/workspaces`).
///
/// Special-Workspaces haben **keine** `id` (Hyprland 0.57.2, `Commands.cpp`: `"id"` nur bei
/// `numberedID()`), benannte normale Workspaces auch nicht. Darum ist `id` optional; die
/// verlässliche Kennung ist `address` (`addressableName()`: „11", „Arbeit", „special:x").
#[derive(Debug, Clone, Deserialize)]
pub struct WorkspaceInfo {
    #[serde(default)]
    pub id: Option<i32>,
    /// Die Adresse für Selector und Lua-Calls (`address` im JSON).
    #[serde(default)]
    pub address: String,
    /// Workspace-Typ (`type` im JSON): „normal", „special".
    #[serde(rename = "type", default)]
    pub wtype: String,
    #[serde(default)]
    pub name: String,
    /// Der Name des Ausgangs, auf dem der Workspace liegt.
    #[serde(default)]
    pub monitor: String,
    #[serde(default)]
    pub windows: usize,
}

/// Eine Workspace-Regel, wie sie Hyprland meldet (`j/workspacerules`).
#[derive(Debug, Clone, Deserialize)]
pub struct WorkspaceRuleInfo {
    /// Die Nummer oder der Name des Workspaces, wie er in der Regel steht.
    #[serde(rename = "workspaceString", default)]
    pub workspace: String,
    #[serde(default = "rule_enabled")]
    pub enabled: bool,
    /// Der Ausgang, auf den die Regel zeigt — leer, wenn die Regel keinen nennt.
    #[serde(default)]
    pub monitor: String,
}

fn rule_enabled() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    MonitorAdded(String),
    MonitorRemoved(String),
    FocusedMon(String),
    Dpms(String),
    /// Die Config wurde neu geladen — die Workspace-Regeln sind dabei weg.
    ConfigReloaded,
    Other(String),
}

pub struct Ipc {
    dir: PathBuf,
}

impl Ipc {
    pub fn new() -> Result<Self, String> {
        let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE")
            .map_err(|_| "HYPRLAND_INSTANCE_SIGNATURE fehlt — laeuft Hyprland?".to_string())?;
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .ok_or_else(|| "XDG_RUNTIME_DIR fehlt".to_string())?;
        let dir = runtime.join("hypr").join(sig);
        if !dir.join(".socket2.sock").exists() {
            return Err(format!("{}: kein Hyprland-Socket", dir.display()));
        }
        Ok(Self { dir })
    }

    fn request(&self, command: &str) -> Result<String, String> {
        let path = self.dir.join(".socket.sock");
        let mut stream = UnixStream::connect(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        stream
            .write_all(command.as_bytes())
            .map_err(|e| format!("{command}: {e}"))?;
        let mut text = String::new();
        stream
            .read_to_string(&mut text)
            .map_err(|e| format!("{command}: {e}"))?;
        Ok(text)
    }

    fn json<T: serde::de::DeserializeOwned>(&self, command: &str) -> Result<T, String> {
        let text = self.request(command)?;
        serde_json::from_str(&text).map_err(|e| format!("{command}: {e}"))
    }

    pub fn monitors(&self) -> Result<Vec<MonitorInfo>, String> {
        self.json("j/monitors")
    }

    /// Alle **verbundenen** Ausgaenge, auch die ausgeschalteten.
    ///
    /// `j/monitors` liefert nur die aktiven; fuer „alles aus" (B3) braucht man die
    /// verbundenen Ausgaenge samt `disabled`. `dpmsStatus` ist kein `disabled`.
    pub fn monitors_all(&self) -> Result<Vec<MonitorInfo>, String> {
        self.json("j/monitors all")
    }

    /// `hyprctl version` — die erste Zeile nennt die Hyprland-Version.
    pub fn version(&self) -> Result<String, String> {
        self.request("version")
    }

    pub fn clients(&self) -> Result<Vec<ClientInfo>, String> {
        self.json("j/clients")
    }

    /// Die Workspaces mit ihrem Ausgang (`j/workspaces`).
    pub fn workspaces(&self) -> Result<Vec<WorkspaceInfo>, String> {
        self.json("j/workspaces")
    }

    /// Die Workspace-Regeln (`j/workspacerules`) — was Hyprland gerade kennt.
    pub fn workspace_rules(&self) -> Result<Vec<WorkspaceRuleInfo>, String> {
        self.json("j/workspacerules")
    }

    /// Lua ausfuehren (`eval`) — z. B. `hl.workspace_rule({ … })`.
    ///
    /// Hyprland antwortet mit `ok`; ein Lua-Fehler kommt als `error: …` zurueck und
    /// darf nicht als Erfolg durchgehen.
    pub fn eval(&self, code: &str) -> Result<String, String> {
        let reply = self.request(&format!("eval {code}"))?;
        if reply.trim_start().starts_with("error") {
            return Err(format!("eval {code}: {}", reply.trim()));
        }
        Ok(reply)
    }

    /// Namen der Ausgaenge, auf denen mindestens ein Fenster liegt.
    pub fn monitors_with_windows(&self) -> Result<Vec<String>, String> {
        let monitors = self.monitors()?;
        let clients = self.clients()?;
        let mut names: Vec<String> = clients
            .iter()
            .filter_map(|c| monitors.iter().find(|m| m.id == c.monitor))
            .map(|m| m.name.clone())
            .collect();
        names.sort();
        names.dedup();
        Ok(names)
    }

    /// Hyprland-Dispatcher, etwa `dpms off eDP-1`.
    pub fn dispatch(&self, command: &str) -> Result<String, String> {
        let reply = self.request(&format!("dispatch {command}"))?;
        // Hyprland antwortet auf einen Dispatcher mit "ok"; ein Lua-Fehler kommt als
        // "error: …" zurueck und darf nicht als Erfolg durchgehen.
        if reply.trim_start().starts_with("error") {
            return Err(format!("dispatch {command}: {}", reply.trim()));
        }
        Ok(reply)
    }

    pub fn events(&self) -> Result<EventStream, String> {
        let path = self.dir.join(".socket2.sock");
        let stream =
            UnixStream::connect(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(EventStream {
            reader: BufReader::new(stream),
        })
    }
}

pub struct EventStream {
    reader: BufReader<UnixStream>,
}

impl EventStream {
    /// Blockiert bis zur naechsten Zeile; `Ok(None)` heisst "Verbindung beendet".
    pub fn next_event(&mut self) -> Result<Option<Event>, String> {
        let mut line = String::new();
        let read = self
            .reader
            .read_line(&mut line)
            .map_err(|e| format!("Event-Socket: {e}"))?;
        if read == 0 {
            return Ok(None);
        }
        Ok(Some(parse_event(line.trim_end_matches(['\r', '\n']))))
    }
}

pub fn parse_event(line: &str) -> Event {
    let Some((name, payload)) = line.split_once(">>") else {
        return Event::Other(line.to_string());
    };
    let field = |index: usize| payload.split(',').nth(index).unwrap_or("").to_string();
    match name {
        "monitoradded" => Event::MonitorAdded(payload.to_string()),
        "monitoraddedv2" => Event::MonitorAdded(field(1)),
        "monitorremoved" => Event::MonitorRemoved(payload.to_string()),
        "monitorremovedv2" => Event::MonitorRemoved(field(1)),
        "focusedmon" => Event::FocusedMon(field(0)),
        "focusedmonv2" => Event::FocusedMon(field(0)),
        "dpms" | "dpmsv2" => Event::Dpms(field(0)),
        "configreloaded" => Event::ConfigReloaded,
        other => Event::Other(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_events_hyprland_actually_sends() {
        assert_eq!(
            parse_event("monitoradded>>HEADLESS-1"),
            Event::MonitorAdded("HEADLESS-1".into())
        );
        assert_eq!(
            parse_event("monitoraddedv2>>4,HEADLESS-1,"),
            Event::MonitorAdded("HEADLESS-1".into())
        );
        assert_eq!(
            parse_event("monitorremoved>>HEADLESS-1"),
            Event::MonitorRemoved("HEADLESS-1".into())
        );
        assert_eq!(
            parse_event("monitorremovedv2>>4,HEADLESS-1,"),
            Event::MonitorRemoved("HEADLESS-1".into())
        );
        assert_eq!(
            parse_event("focusedmon>>eDP-1,31"),
            Event::FocusedMon("eDP-1".into())
        );
        assert_eq!(
            parse_event("focusedmonv2>>eDP-1,31"),
            Event::FocusedMon("eDP-1".into())
        );
    }

    #[test]
    fn parses_dpms_for_future_hyprland_versions() {
        assert_eq!(parse_event("dpms>>DP-5,1"), Event::Dpms("DP-5".into()));
    }

    #[test]
    fn parses_the_config_reload_event() {
        // Nach einem Reload sind die zur Laufzeit geschriebenen Workspace-Regeln weg.
        assert_eq!(parse_event("configreloaded>>"), Event::ConfigReloaded);
    }

    #[test]
    fn reads_the_workspace_and_rule_shapes() {
        let workspaces = r#"[{"address":"11","id":11,"type":"normal","name":"11",
            "monitor":"DP-7","monitorID":2,"windows":0,"hasfullscreen":false,
            "ispersistent":true,"tiledLayout":"dwindle"}]"#;
        let parsed: Vec<WorkspaceInfo> = serde_json::from_str(workspaces).unwrap();
        assert_eq!(parsed[0].id, Some(11));
        assert_eq!(parsed[0].monitor, "DP-7");
        assert_eq!(parsed[0].address, "11");
        assert_eq!(parsed[0].wtype, "normal");

        let rules = r#"[{"workspaceString":"1","enabled":true,"monitor":"HDMI-A-1",
            "default":true,"persistent":true}]"#;
        let parsed: Vec<WorkspaceRuleInfo> = serde_json::from_str(rules).unwrap();
        assert_eq!(parsed[0].workspace, "1");
        assert_eq!(parsed[0].monitor, "HDMI-A-1");
        assert!(parsed[0].enabled);
    }

    #[test]
    fn unknown_and_malformed_lines_stay_other() {
        assert_eq!(parse_event("openlayer>>noctalia-bar"), Event::Other("openlayer".into()));
        assert_eq!(parse_event("ohne-trenner"), Event::Other("ohne-trenner".into()));
    }

    #[test]
    fn monitor_info_reads_the_ipc_shape() {
        let json = r#"{"id":2,"name":"DP-5","description":"LG","make":"LG Electronics",
            "model":"22EA63","serial":"0x01010101","width":1920,"height":1080,
            "refreshRate":60.0,"x":0,"y":0,"transform":1,"scale":1.0,"disabled":false,
            "vrr":false,"dpmsStatus":true,"availableModes":["1920x1080@60.00Hz"]}"#;
        let monitor: MonitorInfo = serde_json::from_str(json).unwrap();
        assert_eq!(monitor.name, "DP-5");
        assert_eq!(monitor.transform, 1);
        assert_eq!(monitor.mode_mhz(), 60000);
        assert!(monitor.dpms);
        assert_eq!(monitor.available_modes.len(), 1);
    }

    #[test]
    fn monitor_info_tolerates_missing_optional_fields() {
        let json = r#"{"id":4,"name":"HEADLESS-1","width":1920,"height":1080,
            "refreshRate":60.0,"x":6640,"y":0,"transform":0,"scale":2.0,"disabled":false}"#;
        let monitor: MonitorInfo = serde_json::from_str(json).unwrap();
        assert_eq!(monitor.make, "");
        assert_eq!(monitor.serial, "");
        assert!(monitor.available_modes.is_empty());
        assert!(!monitor.vrr);
        assert!(monitor.dpms, "fehlendes dpmsStatus heisst: an");
    }

    #[test]
    fn monitor_info_reads_focused_and_active_workspace() {
        let json = r#"{"id":2,"name":"DP-7","width":1920,"height":1080,"refreshRate":60.0,
            "x":0,"y":0,"transform":0,"scale":1.0,"disabled":false,
            "activeWorkspace":{"address":"11","id":11,"type":"normal","name":"11"},
            "focused":true}"#;
        let monitor: MonitorInfo = serde_json::from_str(json).unwrap();
        assert!(monitor.focused);
        assert_eq!(
            monitor.active_workspace.as_ref().and_then(|w| w.id),
            Some(11)
        );
    }

    #[test]
    fn active_workspace_may_lack_the_id() {
        // Ein Special-Workspace hat keine Nummer: activeWorkspace {"address":"","type":"","name":""}.
        let json = r#"{"id":4,"name":"eDP-1","width":1920,"height":1080,"refreshRate":60.0,
            "x":0,"y":0,"transform":0,"scale":1.0,"disabled":false}"#;
        let monitor: MonitorInfo = serde_json::from_str(json).unwrap();
        assert!(monitor.active_workspace.is_none());
        assert!(!monitor.focused);
        let json = r#"{"id":4,"name":"eDP-1","width":1920,"height":1080,"refreshRate":60.0,
            "x":0,"y":0,"transform":0,"scale":1.0,"disabled":true,
            "activeWorkspace":{"address":"","type":"","name":""}}"#;
        let monitor: MonitorInfo = serde_json::from_str(json).unwrap();
        assert!(monitor.active_workspace.is_some());
        assert_eq!(monitor.active_workspace.as_ref().unwrap().id, None);
    }
}
