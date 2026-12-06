//! `~/.config/smart-hyprland-monitors/config.toml` — Regeln pro Ausgang.
//!
//! Identitaet: `name`, `make`, `model`, `serial`. Mindestens eines davon muss gesetzt
//! sein; alle gesetzten Felder muessen exakt zum Ausgang passen. `name` gibt es nur fuer
//! virtuelle Ausgaenge (`hyprctl output create`), die keine make/model/serial melden —
//! bei echten Ausgaengen ist der Name nach einem Re-Plug nicht stabil.
//!
//! Eigenschaften: `enabled`, `mode`, `refresh`, `position`, `scale`, `transform`, `vrr`.
//! Ein fehlendes Feld heisst "nicht anfassen". Unbekannte Felder werden abgelehnt.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Felder, die eine Regel enthalten darf — fuer Fehlermeldungen.
pub const RULE_FIELDS: &str =
    "name, make, model, serial, role, enabled, mode, refresh, position, scale, transform, vrr";

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub output: Vec<Rule>,
    #[serde(default)]
    pub lid: LidSection,
    #[serde(default)]
    pub arrange: ArrangeSection,
    #[serde(default)]
    pub workspaces: WorkspacesSection,
}

/// `[workspaces]` — welche Workspaces zu welcher Rolle gehoeren, und ob die
/// interaktive Steuerung (CLI, D-Bus, GUI) aktiv ist.
///
/// ```toml
/// [workspaces]
/// enabled = false          # Vorgabe: aus
/// main     = [1, 2, 3, 4, 5, 6, 7, 8, 9]
/// left     = [11, 12, 13]
/// right    = [21, 22, 23]
/// internal = [31, 32, 33]
/// ```
///
/// Fehlt der Abschnitt, gilt dieselbe Nummerierung — damit laeuft ein Bestand ohne
/// Aenderung. Weitere Rollen sind erlaubt; sie kommen in der Reihenfolge des
/// Abschnitts (alphabetisch) in die Reihe nach `main`, `left`, `right`.
///
/// `enabled` schaltet nur die *interaktiven* Features ab (CLI, D-Bus, GUI). Die
/// Zuordnung aus 0.5.0 laeuft unabhängig davon weiter — sie ist die Reparatur des
/// Re-Enumerations-Falls, kein Komfort-Feature.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct WorkspacesSection {
    /// Die interaktive Steuerung — Vorgabe: aus.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Leere Workspaces (ohne Fenster) ausblenden — Vorgabe: an.
    #[serde(default)]
    pub hide_empty_workspaces: Option<bool>,
    /// Labels nur bei belegten Workspaces und beim aktiven — Vorgabe: an.
    #[serde(default)]
    pub labels_only_when_occupied: Option<bool>,
    /// Maximale Zeichenzahl fuer nicht-numerische Labels — 0 = unbegrenzt.
    #[serde(default)]
    pub max_label_chars: Option<usize>,
    /// Nur der fokussierte Ausgang hebt seinen aktiven Workspace hervor — Vorgabe: an.
    #[serde(default)]
    pub focused_output_only: Option<bool>,
    /// Rolle -> Workspaces. Alles, was kein benanntes Feld ist, gehoert hierher.
    #[serde(flatten)]
    pub roles: BTreeMap<String, Vec<i32>>,
}

impl WorkspacesSection {
    /// Die Vorgabe, wenn der Abschnitt fehlt.
    pub fn default_roles() -> BTreeMap<String, Vec<i32>> {
        BTreeMap::from([
            ("main".to_string(), (1..=9).collect()),
            ("left".to_string(), vec![11, 12, 13]),
            ("right".to_string(), vec![21, 22, 23]),
            ("internal".to_string(), vec![31, 32, 33]),
        ])
    }

    /// Ist die interaktive Steuerung aktiv? Ohne Abschnitt: nein.
    pub fn enabled(&self) -> bool {
        self.enabled.unwrap_or(false)
    }

    /// Leere Workspaces ausblenden — Vorgabe: **aus** (0.6.0).
    ///
    /// Der Zweck der Nummerierung ist, auch leere Workspaces anwaehlen zu koennen;
    /// `hide_empty_workspaces = true` blendet sie aus und macht sie unwaehlbar.
    pub fn hide_empty_workspaces(&self) -> bool {
        self.hide_empty_workspaces.unwrap_or(false)
    }

    /// Labels nur bei belegten Workspaces und beim aktiven — Vorgabe: an.
    pub fn labels_only_when_occupied(&self) -> bool {
        self.labels_only_when_occupied.unwrap_or(true)
    }

    /// Maximale Zeichenzahl fuer nicht-numerische Labels — 0 = unbegrenzt.
    pub fn max_label_chars(&self) -> usize {
        self.max_label_chars.unwrap_or(0)
    }

    /// Nur der fokussierte Ausgang hebt seinen aktiven Workspace hervor — Vorgabe: an.
    pub fn focused_output_only(&self) -> bool {
        self.focused_output_only.unwrap_or(true)
    }

    /// Rolle -> Workspaces. Ohne Abschnitt gilt die Vorgabe.
    pub fn map(&self) -> BTreeMap<String, Vec<i32>> {
        if self.roles.is_empty() {
            Self::default_roles()
        } else {
            self.roles.clone()
        }
    }

    /// Die Workspaces einer Rolle.
    pub fn of(&self, role: &str) -> Vec<i32> {
        self.map().get(role).cloned().unwrap_or_default()
    }

    /// Alle Rollen, die Workspaces tragen — alphabetisch, damit die Vergabe
    /// deterministisch bleibt.
    pub fn roles(&self) -> Vec<String> {
        self.map().keys().cloned().collect()
    }

    /// Die Nummern muessen positiv sein, darf keine Rolle doppelt beanspruchen und
    /// kein benanntes Feld (`enabled` etc.) als Rollenname vorkommen.
    pub fn validate(&self) -> Result<(), String> {
        let mut seen: BTreeMap<i32, &str> = BTreeMap::new();
        for (role, numbers) in &self.roles {
            if WORKSPACE_OPTIONS.contains(&role.as_str()) {
                return Err(format!(
                    "workspaces.{role}: \"{role}\" ist ein Optionsfeld, kein Rollenname"
                ));
            }
            for number in numbers {
                if *number <= 0 {
                    return Err(format!(
                        "workspaces.{role}: {number} ist keine positive Nummer"
                    ));
                }
                if let Some(other) = seen.insert(*number, role) {
                    return Err(format!(
                        "workspaces: der Workspace {number} steht bei \"{other}\" und bei \"{role}\""
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Die benannten Felder von `[workspaces]` — sie duerfen **nicht** als Rollenname
/// vorkommen (sonst waere `enabled = [7]` ein Gueltigkeitsbruch).
pub const WORKSPACE_OPTIONS: &[&str] = &[
    "enabled",
    "hide_empty_workspaces",
    "labels_only_when_occupied",
    "max_label_chars",
    "focused_output_only",
];

/// `[arrange]` — welches Layout gilt.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ArrangeSection {
    /// `docked` (alle Ausgaenge nach Config), `internal` (nur das interne Panel) oder
    /// `rescue` (alle Ausgaenge an, preferred, Scale 1, nebeneinander).
    pub layout: Option<String>,
}

impl ArrangeSection {
    pub fn internal(&self) -> bool {
        self.layout.as_deref() == Some("internal")
    }

    /// R1: der Rettungsmodus — die Regeln werden nicht angewendet.
    pub fn rescue(&self) -> bool {
        self.layout.as_deref() == Some("rescue")
    }

    pub fn validate(&self) -> Result<(), String> {
        match self.layout.as_deref() {
            None | Some("docked") | Some("internal") | Some("rescue") => Ok(()),
            Some(other) => Err(format!(
                "arrange.layout {other:?}: erlaubt sind \"docked\", \"internal\", \"rescue\""
            )),
        }
    }
}

/// `[lid]` — was beim Deckel passiert. Fehlt der Abschnitt, gilt `suspend` und
/// „nur ohne externe Ausgaenge", also das bisherige Verhalten.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LidSection {
    /// `ignore`, `suspend`, `lock-suspend`.
    pub policy: Option<String>,
    /// Suspend nur, wenn kein externer Ausgang aktiv ist; sonst nur das Panel aus.
    pub only_without_external: Option<bool>,
}

impl LidSection {
    pub fn policy(&self) -> Result<lid::LidPolicy, String> {
        match self.policy.as_deref().unwrap_or("suspend") {
            "ignore" => Ok(lid::LidPolicy::Ignore),
            "suspend" => Ok(lid::LidPolicy::Suspend),
            "lock-suspend" => Ok(lid::LidPolicy::LockSuspend),
            other => Err(format!(
                "lid.policy {other:?}: erlaubt sind \"ignore\", \"suspend\", \"lock-suspend\""
            )),
        }
    }

    pub fn only_without_external(&self) -> bool {
        self.only_without_external.unwrap_or(true)
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    // Identitaet
    pub name: Option<String>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    /// Die Rolle des Ausgangs (`main`, `left`, `right`, `internal`).
    ///
    /// Die Rolle wird **ueber die Identitaet** vergeben, nicht ueber den Namen: so
    /// ueberlebt sie eine Neu-Enumeration (DP-5 -> DP-7). Ohne `role` gilt die bisherige
    /// Logik — die Regel greift nach Identitaet, die Position kommt aus der Regel.
    pub role: Option<String>,
    // Eigenschaften — fehlend heisst "nicht anfassen"
    pub enabled: Option<bool>,
    pub mode: Option<String>,
    pub refresh: Option<f64>,
    pub position: Option<[i32; 2]>,
    pub scale: Option<f64>,
    pub transform: Option<Transform>,
    pub vrr: Option<bool>,
}

/// `transform = 90` oder `transform = "flipped-90"`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Transform {
    Degrees(u32),
    Name(String),
}

/// Identitaet eines Ausgangs, wie sie das Protokoll meldet.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeadId {
    pub name: String,
    pub make: String,
    pub model: String,
    pub serial: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModeSpec {
    Preferred,
    Size { width: i32, height: i32 },
}

impl Transform {
    /// Wert fuer `wl_output.transform` (0..7).
    pub fn to_wlr(&self) -> Result<u32, String> {
        match self {
            Transform::Degrees(d) => match d {
                0 => Ok(0),
                90 => Ok(1),
                180 => Ok(2),
                270 => Ok(3),
                other => Err(format!(
                    "transform {other}: erlaubt sind 0, 90, 180, 270 (Grad) oder \
                     \"normal\", \"flipped\", \"flipped-90\", \"flipped-180\", \"flipped-270\""
                )),
            },
            Transform::Name(s) => match s.to_ascii_lowercase().as_str() {
                "normal" | "0" => Ok(0),
                "90" => Ok(1),
                "180" => Ok(2),
                "270" => Ok(3),
                "flipped" => Ok(4),
                "flipped-90" | "flipped90" => Ok(5),
                "flipped-180" | "flipped180" => Ok(6),
                "flipped-270" | "flipped270" => Ok(7),
                other => Err(format!(
                    "transform {other:?}: erlaubt sind \"normal\", \"90\", \"180\", \"270\", \
                     \"flipped\", \"flipped-90\", \"flipped-180\", \"flipped-270\""
                )),
            },
        }
    }
}

/// Eine Rolle ist ein kurzes Wort — sie steht in Lua-Quelltext und in der Statusausgabe.
pub fn valid_role(role: &str) -> bool {
    !role.is_empty()
        && role
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn parse_mode(s: &str) -> Result<ModeSpec, String> {
    if s.eq_ignore_ascii_case("preferred") {
        return Ok(ModeSpec::Preferred);
    }
    let (w, h) = s
        .split_once('x')
        .ok_or_else(|| format!("mode {s:?}: erwartet \"preferred\" oder \"BREITExHOEHE\""))?;
    let width = w
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("mode {s:?}: Breite {w:?} ist keine Zahl"))?;
    let height = h
        .trim()
        .parse::<i32>()
        .map_err(|_| format!("mode {s:?}: Hoehe {h:?} ist keine Zahl"))?;
    if width <= 0 || height <= 0 {
        return Err(format!("mode {s:?}: Breite und Hoehe muessen positiv sein"));
    }
    Ok(ModeSpec::Size { width, height })
}

impl Rule {
    pub fn has_identity(&self) -> bool {
        self.name.is_some() || self.make.is_some() || self.model.is_some() || self.serial.is_some()
    }

    /// Kurzform der Identitaet fuer Meldungen.
    pub fn identity(&self) -> String {
        let mut parts = Vec::new();
        for (key, value) in [
            ("name", &self.name),
            ("make", &self.make),
            ("model", &self.model),
            ("serial", &self.serial),
        ] {
            if let Some(v) = value {
                parts.push(format!("{key}={v}"));
            }
        }
        if parts.is_empty() {
            "(ohne Identitaet)".to_string()
        } else {
            parts.join(" ")
        }
    }

    /// Alle gesetzten Identitaetsfelder muessen exakt uebereinstimmen.
    pub fn matches(&self, head: &HeadId) -> bool {
        fn eq(rule: &Option<String>, head: &str) -> bool {
            match rule {
                None => true,
                Some(v) => v == head,
            }
        }
        eq(&self.name, &head.name)
            && eq(&self.make, &head.make)
            && eq(&self.model, &head.model)
            && eq(&self.serial, &head.serial)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.has_identity() {
            return Err(format!(
                "Regel braucht mindestens eines der Felder name, make, model, serial \
                 (erlaubte Felder: {RULE_FIELDS})"
            ));
        }
        self.validate_properties()
    }

    /// Nur die Eigenschaften — fuer `shm set`, das den Ausgang ueber den Namen waehlt.
    pub fn validate_properties(&self) -> Result<(), String> {
        if let Some(role) = &self.role
            && !valid_role(role)
        {
            return Err(format!(
                "role {role:?}: erlaubt sind Buchstaben, Ziffern, `-` und `_`"
            ));
        }
        if self.refresh.is_some() && self.mode.is_none() {
            return Err("refresh ohne mode: erst mode setzen".to_string());
        }
        if let Some(scale) = self.scale
            && !(scale > 0.0 && scale <= 10.0)
        {
            return Err(format!("scale {scale}: erlaubt ist 0 < scale <= 10"));
        }
        if let Some(refresh) = self.refresh
            && !(refresh > 0.0 && refresh <= 1000.0)
        {
            return Err(format!("refresh {refresh}: erlaubt ist 0 < refresh <= 1000 (Hz)"));
        }
        if let Some(mode) = &self.mode {
            parse_mode(mode)?;
        }
        if let Some(transform) = &self.transform {
            transform.to_wlr()?;
        }
        Ok(())
    }
}

impl Config {
    pub fn default_path() -> PathBuf {
        Self::path_for(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )
    }

    /// `$XDG_CONFIG_HOME/smart-hyprland-monitors/config.toml`, sonst `~/.config/…`.
    pub fn path_for(xdg_config_home: Option<std::ffi::OsString>, home: Option<std::ffi::OsString>) -> PathBuf {
        let base = match xdg_config_home {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(home.unwrap_or_else(|| ".".into())).join(".config"),
        };
        base.join("smart-hyprland-monitors").join("config.toml")
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            format!(
                "Config {}: {e}\n  lege sie an oder uebergib --config PATH",
                path.display()
            )
        })?;
        Self::parse(&text, path)
    }

    pub fn parse(text: &str, path: &Path) -> Result<Self, String> {
        let config: Config = toml::from_str(text).map_err(|e| {
            format!(
                "Config {}: {e}\n  erlaubte Felder je Regel: {RULE_FIELDS}",
                path.display()
            )
        })?;
        for (index, rule) in config.output.iter().enumerate() {
            rule.validate().map_err(|e| {
                format!(
                    "Config {}: Regel {} ({}): {e}",
                    path.display(),
                    index + 1,
                    rule.identity()
                )
            })?;
        }
        config
            .lid
            .policy()
            .map_err(|e| format!("Config {}: {e}", path.display()))?;
        config
            .arrange
            .validate()
            .map_err(|e| format!("Config {}: {e}", path.display()))?;
        config
            .workspaces
            .validate()
            .map_err(|e| format!("Config {}: {e}", path.display()))?;
        Ok(config)
    }

    /// Erste passende Regel; die Reihenfolge in der Datei entscheidet.
    pub fn rule_for(&self, head: &HeadId) -> Option<&Rule> {
        self.output.iter().find(|rule| rule.matches(head))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(name: &str, make: &str, model: &str, serial: &str) -> HeadId {
        HeadId {
            name: name.into(),
            make: make.into(),
            model: model.into(),
            serial: serial.into(),
        }
    }

    fn parse(text: &str) -> Result<Config, String> {
        Config::parse(text, Path::new("/tmp/test.toml"))
    }

    #[test]
    fn rule_matches_by_make_model_serial() {
        let config = parse(
            r#"
[[output]]
make = "LG Electronics"
model = "22EA63"
serial = "0x01010101"
position = [0, 0]
transform = 90
"#,
        )
        .unwrap();
        let rule = config
            .rule_for(&head("DP-5", "LG Electronics", "22EA63", "0x01010101"))
            .expect("Regel muss greifen");
        assert_eq!(rule.position, Some([0, 0]));
        assert_eq!(rule.transform, Some(Transform::Degrees(90)));
        // Anderer Serial -> keine Regel, auch wenn make/model stimmen.
        assert!(config
            .rule_for(&head("DP-7", "LG Electronics", "22EA63", "anders"))
            .is_none());
    }

    #[test]
    fn partial_identity_matches_only_specified_fields() {
        let config = parse(
            r#"
[[output]]
model = "MSI MAG321CQR"
scale = 1.5
"#,
        )
        .unwrap();
        assert!(config
            .rule_for(&head("HDMI-A-1", "Microstep", "MSI MAG321CQR", "KA3H"))
            .is_some());
        assert!(config
            .rule_for(&head("DP-1", "Microstep", "22EA63", "KA3H"))
            .is_none());
    }

    #[test]
    fn first_matching_rule_wins() {
        let config = parse(
            r#"
[[output]]
make = "LG Electronics"
position = [1, 1]

[[output]]
make = "LG Electronics"
model = "22EA63"
position = [2, 2]
"#,
        )
        .unwrap();
        let rule = config
            .rule_for(&head("DP-5", "LG Electronics", "22EA63", "0x01010101"))
            .unwrap();
        assert_eq!(rule.position, Some([1, 1]));
    }

    #[test]
    fn missing_property_fields_mean_do_not_touch() {
        let config = parse(
            r#"
[[output]]
name = "HEADLESS-1"
"#,
        )
        .unwrap();
        let rule = &config.output[0];
        assert!(rule.enabled.is_none());
        assert!(rule.mode.is_none());
        assert!(rule.refresh.is_none());
        assert!(rule.position.is_none());
        assert!(rule.scale.is_none());
        assert!(rule.transform.is_none());
        assert!(rule.vrr.is_none());
    }

    #[test]
    fn unknown_field_is_rejected_with_a_clear_message() {
        let err = parse(
            r#"
[[output]]
make = "LG Electronics"
position = [0, 0]
modus = "1920x1080"
"#,
        )
        .unwrap_err();
        assert!(err.contains("modus"), "Meldung nennt das Feld: {err}");
        assert!(err.contains("/tmp/test.toml"), "Meldung nennt die Datei: {err}");
        assert!(err.contains("unknown field"), "serde-Grund: {err}");
    }

    #[test]
    fn unknown_top_level_field_is_rejected() {
        let err = parse("ausgang = 1\n").unwrap_err();
        assert!(err.contains("unknown field"), "{err}");
    }

    #[test]
    fn a_rule_can_carry_a_role() {
        let config = parse(
            r#"
[[output]]
make = "LG Electronics"
model = "22EA63"
role = "left"
"#,
        )
        .unwrap();
        let rule = config
            .rule_for(&head("DP-7", "LG Electronics", "22EA63", "0x01010101"))
            .expect("Regel muss greifen");
        assert_eq!(rule.role.as_deref(), Some("left"));
    }

    #[test]
    fn a_role_must_be_a_short_word() {
        let err = parse("[[output]]\nmake = \"X\"\nrole = \"links aussen\"\n").unwrap_err();
        assert!(err.contains("role"), "{err}");
    }

    #[test]
    fn the_workspace_section_is_read() {
        let config = parse(
            r#"
[workspaces]
main = [1, 2, 3]
left = [11, 12, 13]
"#,
        )
        .unwrap();
        assert_eq!(config.workspaces.of("main"), vec![1, 2, 3]);
        assert_eq!(config.workspaces.of("left"), vec![11, 12, 13]);
        assert!(config.workspaces.of("right").is_empty());
        assert_eq!(config.workspaces.roles(), vec!["left", "main"]);
    }

    #[test]
    fn without_the_workspace_section_the_numbering_is_the_preset() {
        let config = parse("[[output]]\nmake = \"X\"\n").unwrap();
        assert_eq!(config.workspaces.of("main"), (1..=9).collect::<Vec<i32>>());
        assert_eq!(config.workspaces.of("left"), vec![11, 12, 13]);
        assert_eq!(config.workspaces.of("right"), vec![21, 22, 23]);
        assert_eq!(config.workspaces.of("internal"), vec![31, 32, 33]);
    }

    #[test]
    fn a_workspace_number_must_be_positive() {
        let err = parse("[workspaces]\nmain = [0]\n").unwrap_err();
        assert!(err.contains("positive"), "{err}");
    }

    #[test]
    fn rule_without_identity_is_rejected() {
        let err = parse("[[output]]\nposition = [0, 0]\n").unwrap_err();
        assert!(err.contains("mindestens eines der Felder"), "{err}");
        assert!(err.contains("Regel 1"), "{err}");
    }

    #[test]
    fn refresh_without_mode_is_rejected() {
        let err = parse("[[output]]\nmake = \"X\"\nrefresh = 60\n").unwrap_err();
        assert!(err.contains("refresh ohne mode"), "{err}");
    }

    #[test]
    fn invalid_values_are_rejected() {
        assert!(parse("[[output]]\nmake = \"X\"\nscale = 0\n").is_err());
        assert!(parse("[[output]]\nmake = \"X\"\ntransform = 45\n").is_err());
        assert!(parse("[[output]]\nmake = \"X\"\nmode = \"breit x hoch\"\n").is_err());
        assert!(parse("[[output]]\nmake = \"X\"\nmode = \"1920x1080\"\nrefresh = -1\n").is_err());
    }

    #[test]
    fn transform_maps_to_wlr_enum() {
        assert_eq!(Transform::Degrees(0).to_wlr().unwrap(), 0);
        assert_eq!(Transform::Degrees(90).to_wlr().unwrap(), 1);
        assert_eq!(Transform::Degrees(180).to_wlr().unwrap(), 2);
        assert_eq!(Transform::Degrees(270).to_wlr().unwrap(), 3);
        assert_eq!(Transform::Name("normal".into()).to_wlr().unwrap(), 0);
        assert_eq!(Transform::Name("flipped".into()).to_wlr().unwrap(), 4);
        assert_eq!(Transform::Name("flipped-90".into()).to_wlr().unwrap(), 5);
        assert_eq!(Transform::Name("FLIPPED-270".into()).to_wlr().unwrap(), 7);
        assert!(Transform::Name("schraeg".into()).to_wlr().is_err());
    }

    #[test]
    fn mode_parses_preferred_and_size() {
        assert_eq!(parse_mode("preferred").unwrap(), ModeSpec::Preferred);
        assert_eq!(parse_mode("PREFERRED").unwrap(), ModeSpec::Preferred);
        assert_eq!(
            parse_mode("1920x1080").unwrap(),
            ModeSpec::Size {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(
            parse_mode(" 2560 x 1440 ").unwrap(),
            ModeSpec::Size {
                width: 2560,
                height: 1440
            }
        );
        assert!(parse_mode("1920").is_err());
        assert!(parse_mode("0x0").is_err());
    }

    #[test]
    fn config_path_honours_xdg_config_home() {
        assert_eq!(
            Config::path_for(Some("/xdg".into()), Some("/home/x".into())),
            PathBuf::from("/xdg/smart-hyprland-monitors/config.toml")
        );
        assert_eq!(
            Config::path_for(None, Some("/home/x".into())),
            PathBuf::from("/home/x/.config/smart-hyprland-monitors/config.toml")
        );
        assert_eq!(
            Config::path_for(None, None),
            PathBuf::from("./.config/smart-hyprland-monitors/config.toml")
        );
    }

    #[test]
    fn empty_config_is_valid() {
        assert_eq!(parse("").unwrap(), Config::default());
    }
}
