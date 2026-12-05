//! Letzter bekannter Zustand: `$XDG_STATE_HOME/smart-hyprland-monitors/state.json`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StateFile {
    pub version: u32,
    pub unix_seconds: u64,
    /// `Some(false)`, wenn ein anderer wlr-output-management-Client die Eintraege haelt
    /// und Anwenden deshalb wirkungslos blieb.
    pub effective: Option<bool>,
    pub outputs: Vec<OutputState>,
    /// Schnappschuss der betroffenen Ausgaenge von **vor** dem letzten Anwenden.
    /// `shm undo` stellt ihn wieder her und verbraucht ihn damit.
    #[serde(default)]
    pub undo: Option<Undo>,
}

/// Zustand der Ausgaenge, die beim letzten Anwenden angefasst wurden — davor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Undo {
    pub unix_seconds: u64,
    pub outputs: Vec<OutputState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputState {
    pub name: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub enabled: bool,
    pub mode: Option<String>,
    pub refresh: Option<f64>,
    pub position: [i32; 2],
    pub scale: f64,
    pub transform: String,
    pub vrr: bool,
    /// Identitaet der Regel, die beim Schreiben galt.
    pub rule: Option<String>,
    /// Zeitpunkt, zu dem dieser Zustand zuletzt gegen die Regel verifiziert wurde.
    /// Nur solche Eintraege gelten als „letzter guter Zustand" (B3).
    #[serde(default)]
    pub verified_at: Option<u64>,
}

/// Sekunden seit der Unix-Epoche — Zeitstempel fuer Zustand, Schnappschuss und Verifikation.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl StateFile {
    pub fn new(effective: Option<bool>, outputs: Vec<OutputState>) -> Self {
        Self {
            version: 2,
            unix_seconds: now_secs(),
            effective,
            outputs,
            undo: None,
        }
    }

    pub fn default_path() -> PathBuf {
        Self::path_for(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
    }

    /// `$XDG_STATE_HOME/smart-hyprland-monitors/state.json`, sonst `~/.local/state/…`.
    pub fn path_for(xdg_state_home: Option<std::ffi::OsString>, home: Option<std::ffi::OsString>) -> PathBuf {
        let base = match xdg_state_home {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(home.unwrap_or_else(|| ".".into()))
                .join(".local")
                .join("state"),
        };
        base.join("smart-hyprland-monitors").join("state.json")
    }

    /// Atomar schreiben: erst in eine Nebendatei, dann umbenennen.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Zustandsordner {}: {e}", parent.display()))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Zustand serialisieren: {e}"))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(())
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StateFile {
        StateFile::new(
            Some(true),
            vec![OutputState {
                name: "DP-5".into(),
                make: "LG Electronics".into(),
                model: "22EA63".into(),
                serial: "0x01010101".into(),
                enabled: true,
                mode: Some("1920x1080".into()),
                refresh: Some(60.0),
                position: [0, 0],
                scale: 1.0,
                transform: "90".into(),
                vrr: false,
                rule: Some("make=LG Electronics model=22EA63".into()),
                verified_at: Some(1_700_000_000),
            }],
        )
    }

    fn temp_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shm-state-test-{}-{tag}", std::process::id()));
        dir.join("smart-hyprland-monitors").join("state.json")
    }

    #[test]
    fn round_trips_through_json() {
        let state = sample();
        let text = serde_json::to_string(&state).unwrap();
        let back: StateFile = serde_json::from_str(&text).unwrap();
        assert_eq!(state, back);
    }

    #[test]
    fn writes_and_reads_back_and_creates_parent_dirs() {
        let path = temp_path("write");
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
        let state = sample();
        state.write(&path).unwrap();
        assert!(path.exists(), "Datei wurde angelegt");
        assert_eq!(StateFile::read(&path).unwrap(), state);
        // Keine Reste der Nebendatei.
        assert!(!path.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn overwrites_previous_state() {
        let path = temp_path("overwrite");
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
        sample().write(&path).unwrap();
        let second = StateFile::new(Some(false), vec![]);
        second.write(&path).unwrap();
        assert_eq!(StateFile::read(&path).unwrap(), second);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn missing_file_is_an_error_with_the_path() {
        let err = StateFile::read(Path::new("/gibt/es/nicht/state.json")).unwrap_err();
        assert!(err.contains("/gibt/es/nicht/state.json"), "{err}");
    }

    #[test]
    fn broken_json_is_an_error_with_the_path() {
        let path = temp_path("broken");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ kein json").unwrap();
        let err = StateFile::read(&path).unwrap_err();
        assert!(err.contains("state.json"), "{err}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn state_path_honours_xdg_state_home() {
        assert_eq!(
            StateFile::path_for(Some("/xdg".into()), Some("/home/x".into())),
            PathBuf::from("/xdg/smart-hyprland-monitors/state.json")
        );
        assert_eq!(
            StateFile::path_for(None, Some("/home/x".into())),
            PathBuf::from("/home/x/.local/state/smart-hyprland-monitors/state.json")
        );
    }

    #[test]
    fn effective_false_survives_the_round_trip() {
        let state = StateFile::new(Some(false), vec![]);
        let text = serde_json::to_string(&state).unwrap();
        assert!(text.contains("\"effective\":false"));
        assert_eq!(serde_json::from_str::<StateFile>(&text).unwrap(), state);
    }

    #[test]
    fn undo_snapshot_survives_the_round_trip() {
        let mut state = sample();
        state.undo = Some(Undo {
            unix_seconds: 42,
            outputs: vec![OutputState {
                enabled: false,
                verified_at: None,
                ..state.outputs[0].clone()
            }],
        });
        let text = serde_json::to_string(&state).unwrap();
        let back: StateFile = serde_json::from_str(&text).unwrap();
        assert_eq!(back.undo.as_ref().unwrap().unix_seconds, 42);
        assert!(!back.undo.as_ref().unwrap().outputs[0].enabled);
        assert_eq!(back, state);
    }

    #[test]
    fn a_state_file_without_the_new_fields_still_parses() {
        // 0.2.0 kannte weder `undo` noch `verified_at`.
        let text = r#"{"version":1,"unix_seconds":7,"effective":null,"outputs":[{
            "name":"DP-5","make":"LG","model":"22EA63","serial":"","enabled":true,
            "mode":"1920x1080","refresh":60.0,"position":[0,0],"scale":1.0,
            "transform":"90","vrr":false,"rule":null}]}"#;
        let state: StateFile = serde_json::from_str(text).unwrap();
        assert_eq!(state.undo, None);
        assert_eq!(state.outputs[0].verified_at, None);
        assert!(state.outputs[0].enabled);
    }
}
