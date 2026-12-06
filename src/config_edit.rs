//! Gezielte Text-Edits an der Config-Datei: Kommentare und Reihenfolge bleiben,
//! nur die betroffene Zeile ändert sich. Atomic: Temp-Datei + rename (wie `state.rs`).
//!
//! Es gibt genau zwei Edits:
//! - `set_output_role_text`: `role = …` in einer `[[output]]`-Regel setzen oder ergänzen.
//!   Die Regel wird über die Identität des Ausgangs gefunden (make/model/serial;
//!   `name` greift als Rückfall für Regeln ohne Identitätsfelder).
//! - `set_workspace_numbers_text`: `<rolle> = [...]` in `[workspaces]` ersetzen.
//!
//! **Schreibsperre (Blocker e):** shmd-SetRole, die CLI und `display-mode` teilen dieselbe
//! Datei. Jeder Schreibzugriff laeuft unter `flock` auf `config.toml.lock`, der Temp-Name
//! ist prozesseindeutig (`config.toml.<pid>.tmp`). So verlieren parallele oder
//! ueberlappende Edits sich nicht.

use std::path::{Path, PathBuf};

use crate::config::HeadId;

/// Schliesst ein `flock` (Datei-Sperrung) — der Rust-Standard hat keine Dateisperren.
///
/// `libc::flock` via FFI statt einer Dependency: nur `LOCK_EX` + `LOCK_UN`, beide sind
/// auf jedem POSIX-System vorhanden.
mod flock {
    use std::os::fd::AsRawFd;
    use std::path::Path;

    /// `LOCK_EX` — exklusive Sperre.
    const LOCK_EX: libc::c_int = 2;
    /// `LOCK_UN` — Sperre loeschen.
    const LOCK_UN: libc::c_int = 8;

    unsafe extern "C" {
        fn flock(fd: libc::c_int, operation: libc::c_int) -> libc::c_int;
    }

    /// Eine gehaltene Sperre: gibt die Datei beim Drop wieder frei.
    pub struct Guard {
        file: std::fs::File,
    }

    impl Guard {
        /// Sperrt die Datei exklusive blockierend.
        pub fn lock(path: &Path) -> Result<Self, String> {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            // SAFETY: `file.as_raw_fd()` ist gueltig, solange `file` lebt.
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX) };
            if rc != 0 {
                return Err(format!(
                    "flock {}: {}",
                    path.display(),
                    std::io::Error::last_os_error()
                ));
            }
            Ok(Self { file })
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: `self.file` lebt noch; `LOCK_UN` hebt die Sperre auf.
            let _ = unsafe { flock(self.file.as_raw_fd(), LOCK_UN) };
        }
    }
}

/// Setzt `role = "<role>"` in der ersten `[[output]]`-Regel, deren gesetzte
/// Identitätsfelder zu `head` passen. Fehlt die `role`-Zeile, wird sie am Ende des
/// Blocks eingefügt. Passt keine Regel: Fehler „keine Regel fuer diesen Ausgang".
pub fn set_output_role_text(text: &str, head: &HeadId, role: &str) -> Result<String, String> {
    let (start, end) = rule_block(text, head)?;
    let entry = format!("role = \"{role}\"");
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    match lines[start..end]
        .iter()
        .position(|line| is_key_line(line, "role"))
    {
        Some(offset) => {
            // Nur den Wert ersetzen — Zeilenenden-Kommentare bleiben erhalten.
            //
            // Die Zeile wird vollstaendig neu aufgebaut: der Schluessel ist immer
            // `role`, der Key-Praefix der alten Zeile darf **nicht** vorangestellt
            // werden (sonst `role= role = "left"` — doppeltes Key, ungueltiges TOML).
            let line = &lines[start + offset];
            let (_, rest) = line.split_once('=').expect("is_key_line");
            let comment = match rest.find('#') {
                Some(index) => format!("  {}", &rest[index..]),
                None => String::new(),
            };
            lines[start + offset] = format!("role = \"{role}\"{comment}");
        }
        None => {
            // Am Blockende einfügen; Zeilenenden des Blocks bleiben.
            lines.insert(end, entry);
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

/// Die Zeilengrenzen `[start, end)` des Blocks der ersten Regel, deren gesetzte
/// Identitätsfelder zu `head` passen.
fn rule_block(text: &str, head: &HeadId) -> Result<(usize, usize), String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut cursor: usize = 0;
    while cursor < lines.len() {
        // Blockanfang: die Zeile der Regel.
        if lines[cursor].trim() != "[[output]]" {
            cursor += 1;
            continue;
        }
        let end = lines[cursor + 1..]
            .iter()
            .position(|line| line.trim_start().starts_with('['))
            .map(|offset| cursor + 1 + offset)
            .unwrap_or(lines.len());
        if block_matches(&lines[cursor..end], head) {
            return Ok((cursor, end));
        }
        cursor = end;
    }
    Err("keine Regel fuer diesen Ausgang".to_string())
}

/// Passt der Block? Jedes gesetzte Identitätsfeld des Blocks muss dem Kopf entsprechen;
/// Felder, die der Block nicht setzt, sind frei (die Regel kann sie lassen).
fn block_matches(lines: &[&str], head: &HeadId) -> bool {
    fn value(lines: &[&str], key: &str) -> Option<String> {
        lines.iter().find_map(|line| {
            let (k, v) = line.split_once('=')?;
            if k.trim() != key {
                return None;
            }
            let v = v.trim();
            Some(v.trim_matches('"').to_string())
        })
    }
    for (key, head_value) in [
        ("name", &head.name),
        ("make", &head.make),
        ("model", &head.model),
        ("serial", &head.serial),
    ] {
        if let Some(block_value) = value(lines, key)
            && !block_value.is_empty()
            && &block_value != head_value
        {
            return false;
        }
    }
    // Mindestens ein Feld muss gesetzt sein — sonst wäre jede Regel passend.
    [
        value(lines, "name"),
        value(lines, "make"),
        value(lines, "model"),
        value(lines, "serial"),
    ]
    .iter()
    .any(|v| v.as_deref().is_some_and(|v| !v.is_empty()))
}

/// Gehört die Zeile zu einem Schlüssel (`role = …`)? — `roleshift = …` gehört nicht dazu.
pub fn is_key_line(line: &str, key: &str) -> bool {
    line.split_once('=')
        .map(|(k, _)| k.trim() == key)
        .unwrap_or(false)
}

/// Gehört die Zeile zur `role`-Zeile einer `[[output]]`-Regel (`role = …`)?
pub fn is_role_line(line: &str) -> bool {
    is_key_line(line, "role")
}

/// Entfernt die `role`-Zeile aus der ersten `[[output]]`-Regel, die einen Satz
/// von Identitätsfeldern setzt — der Rueckgaengig auf „automatisch".
pub fn remove_output_role_text(text: &str, head: &HeadId) -> Result<String, String> {
    let (start, end) = rule_block(text, head)?;
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    match lines[start..end].iter().position(|line| is_role_line(line)) {
        Some(offset) => {
            lines.remove(start + offset);
        }
        None => return Err("keine Rolle gesetzt — nichts zu entfernen".to_string()),
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

/// Ersetzt die Nummern einer Rolle in `[workspaces]`: `<rolle> = [1, 2, 3]`.
/// Fehlt der Abschnitt oder die Rolle, wird die Zeile am Ende des Abschnitts
/// eingefügt; fehlt der Abschnitt ganz, wird er angehängt.
pub fn set_workspace_numbers_text(text: &str, role: &str, ids: &[i32]) -> Result<String, String> {
    let entry = format!(
        "{role} = [{}]",
        ids.iter().map(i32::to_string).collect::<Vec<_>>().join(", ")
    );
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let section = match lines.iter().position(|line| line.trim() == "[workspaces]") {
        Some(index) => index,
        None => {
            if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[workspaces]".to_string());
            lines.push(entry);
            let mut out = lines.join("\n");
            out.push('\n');
            return Ok(out);
        }
    };
    let end = lines[section + 1..]
        .iter()
        .position(|line| line.trim_start().starts_with('['))
        .map(|offset| section + 1 + offset)
        .unwrap_or(lines.len());
    match lines[section + 1..end]
        .iter()
        .position(|line| is_key_line(line, role))
    {
        Some(offset) => lines[section + 1 + offset] = entry,
        None => lines.insert(end, entry),
    }
    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

/// Atomic schreiben: prozesseindeutiger Temp-Name, dann umbenennen.
///
/// Der Name traegt die PID (`config.toml.<pid>.tmp`), damit zwei parallele Schreiber
/// sich nicht die Temp-Datei teilen. Umbenennen ist auf demselben Dateisystem atomar.
pub fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = temp_path(path);
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(())
}

/// Der prozesseindeutige Temp-Name einer Config-Datei.
fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    path.with_file_name(name)
}

/// Lies die Config unter `flock` auf `<config>.lock`, editiere sie mit `edit` und
/// schreibe sie atomar — alles unter einer Sperre.
///
/// Der Kandidat wird **vor** dem Schreiben durch [`crate::config::Config::parse`]
/// gefuehrt (Blocker c): eine ungueltige Config landet nicht auf der Platte.
/// Schreiber und Editor teilen dieselbe Sperre, damit sie sich nicht in die Quere
/// kommen (Blocker e).
pub fn with_config_lock<F>(path: &Path, edit: F) -> Result<(), String>
where
    F: FnOnce(&str) -> Result<String, String>,
{
    let lock = flock::Guard::lock(&lock_path(path))
        .map_err(|e| format!("Config {}: {e}", path.display()))?;
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("Config {}: {e}", path.display())),
    };
    let candidate = edit(&text)?;
    // Validate-vor-Rename (Blocker c): die Kandidaten-Config muss parsebar sein.
    crate::config::Config::parse(&candidate, path)?;
    write_atomic(path, &candidate)
        .map_err(|e| format!("Config {}: {e}", path.display()))?;
    drop(lock);
    Ok(())
}

/// Der Name der Sperrdatei zu einer Config-Datei (`config.toml` → `config.toml.lock`).
fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head() -> HeadId {
        HeadId {
            name: "DP-5".into(),
            make: "LG Electronics".into(),
            model: "22EA63".into(),
            serial: "0x01010101".into(),
        }
    }

    const CONFIG: &str = r#"[[output]]
name = "DP-5"
make = "LG Electronics"
model = "22EA63"
serial = "0x01010101"
role = "left"  # links
scale = 1.5
"#;

    /// Parse-Kandidaten muessen gueltiges TOML sein — das ist das echte Gate von
    /// `with_config_lock` (Blocker c).
    fn parse_ok(text: &str) -> crate::config::Config {
        crate::config::Config::parse(text, std::path::Path::new("/tmp/shm-edit.toml"))
            .expect("Kandidat ist gueltige TOML-Config")
    }

    #[test]
    fn role_line_is_replaced_and_the_comment_survives() {
        let out = set_output_role_text(CONFIG, &head(), "main").expect("edit");
        // Exakte Zeilen-Pruefung — `contains` wuerde die Guelschzeile
        // `role= role = "main"` nicht sehen (er enthaelt das Teilstring).
        let lines: Vec<&str> = out.lines().collect();
        // (Die erste Zeile von `CONFIG` ist leer — das rohe Literal beginnt mit
        // einem Zeilenumbruch — deshalb liegen `role` und `scale` auf 5 und 6.)
        assert_eq!(lines[5], "role = \"main\"  # links", "{out}");
        assert_eq!(lines[6], "scale = 1.5", "{out}");
        assert_eq!(lines.len(), CONFIG.lines().count(), "{out}");
        // Der Parse ist das echte Gate: ein doppeltes Key faellt hier auf.
        let config = parse_ok(&out);
        assert_eq!(config.output[0].role.as_deref(), Some("main"));
    }

    #[test]
    fn existing_role_is_replaced_exactly_once() {
        // Der Live-Fall: eine bestehende `role`-Zeile wird auf eine andere Rolle
        // gesetzt. Vorher wurde daraus `role= role = "right"` (doppeltes Key) —
        // Blocker c hat den Kandidaten abgefangen, aber der Set schlug fehl.
        let out = set_output_role_text(CONFIG, &head(), "right").expect("edit");
        let config = parse_ok(&out);
        assert_eq!(config.output[0].role.as_deref(), Some("right"));
        // Genau EINE role-Zeile, kein uebrig gebliebenes `left`.
        let role_lines: Vec<&str> = out
            .lines()
            .filter(|line| is_role_line(line))
            .collect();
        assert_eq!(role_lines.len(), 1, "{out}");
        assert!(out.contains("role = \"right\""), "{out}");
        assert!(!out.contains("role = \"left\""), "{out}");
        // Der Zeilenenden-Kommentar bleibt.
        assert!(out.contains("# links"), "{out}");
    }

    #[test]
    fn missing_role_line_is_appended_at_block_end() {
        let config = "[[output]]\nname = \"DP-5\"\nscale = 1.5\n";
        let out = set_output_role_text(config, &head(), "right").expect("edit");
        assert!(out.trim_end().ends_with("role = \"right\""), "{out}");
        assert!(out.contains("scale = 1.5"), "{out}");
    }

    #[test]
    fn the_right_block_is_edited_when_several_exist() {
        let config = "\
[[output]]
make = \"Other\"

[[output]]
make = \"LG Electronics\"
model = \"22EA63\"
serial = \"0x01010101\"
role = \"left\"
";
        let out = set_output_role_text(config, &head(), "main").expect("edit");
        assert!(out.contains("role = \"main\""), "{out}");
        assert!(!out.contains("role = \"left\""), "{out}");
    }

    #[test]
    fn rule_without_identity_fields_falls_back_to_name() {
        // Der Block setzt nur `name` — die Identitätsprüfung läuft über `name`.
        let config = "[[output]]\nname = \"DP-5\"\n";
        let out = set_output_role_text(config, &head(), "left").expect("edit");
        assert!(out.contains("role = \"left\""), "{out}");
    }

    #[test]
    fn unknown_output_is_an_error_not_a_silent_edit() {
        let other = HeadId {
            name: "DP-9".into(),
            make: "Other".into(),
            model: String::new(),
            serial: String::new(),
        };
        let err = set_output_role_text(CONFIG, &other, "main").expect_err("keine Regel");
        assert!(err.contains("keine Regel fuer diesen Ausgang"), "{err}");
    }

    #[test]
    fn workspaces_numbers_are_replaced() {
        let config = "\
[workspaces]
enabled = true
main = [1, 2, 3]
left = [11, 12]
";
        let out = set_workspace_numbers_text(config, "left", &[21, 22, 23]).expect("edit");
        assert!(out.contains("left = [21, 22, 23]"), "{out}");
        assert!(out.contains("main = [1, 2, 3]"), "{out}");
        assert!(out.contains("enabled = true"), "{out}");
    }

    #[test]
    fn workspaces_role_line_is_appended_when_missing() {
        let config = "[workspaces]\nenabled = true\nmain = [1]\n";
        let out = set_workspace_numbers_text(config, "right", &[31]).expect("edit");
        assert!(out.contains("right = [31]"), "{out}");
        assert!(out.contains("main = [1]"), "{out}");
    }

    #[test]
    fn workspaces_section_is_created_when_absent() {
        let out = set_workspace_numbers_text("[[output]]\nname = \"DP-5\"\n", "left", &[11])
            .expect("edit");
        assert!(out.contains("[workspaces]"), "{out}");
        assert!(out.contains("left = [11]"), "{out}");
    }

    #[test]
    fn atomic_write_keeps_a_readable_file() {
        let dir = std::env::temp_dir().join(format!(
            "shm-config-edit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("zeit")
                .as_nanos()
        ));
        let path = dir.join("config.toml");
        write_atomic(&path, "a = 1\n").expect("write");
        write_atomic(&path, "b = 2\n").expect("rewrite");
        let text = std::fs::read_to_string(&path).expect("read");
        assert_eq!(text, "b = 2\n");
        // Blocker e: der Temp-Name ist prozesseindeutig, nicht fix `.toml.tmp`.
        assert!(!path.with_extension("toml.tmp").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_candidate_is_rejected_before_write() {
        // Blocker c: eine ungueltige Config landet nicht auf der Platte.
        let dir = std::env::temp_dir().join(format!(
            "shm-config-validate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("zeit")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[[output]]\nname = \"DP-5\"\n").unwrap();
        // Ein Editor, der eine ungueltige Config zurueckgibt.
        let result = with_config_lock(&path, |_| Ok("bogus = [".to_string()));
        assert!(result.is_err(), "ungueltige Config muss abgelehnt werden");
        // Die Datei ist unveraendert.
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("name = \"DP-5\""), "{text}");
        std::fs::remove_dir_all(&dir).ok();
    }
}