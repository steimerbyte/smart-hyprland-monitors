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
}

impl StateFile {
    pub fn new(effective: Option<bool>, outputs: Vec<OutputState>) -> Self {
        Self {
            version: 1,
            unix_seconds: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            effective,
            outputs,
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
}
