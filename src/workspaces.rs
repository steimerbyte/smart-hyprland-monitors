//! Die Workspace-Ansicht: was `shm workspaces`, die GUI und `ListWorkspaces` zeigen.
//!
//! Der Builder ist eine **reine Funktion** über (Rollenvergabe, Ausgaenge, Workspaces,
//! Optionen) — ohne Hyprland testbar. Die Aufrufe an Hyprland (Wechseln, Verschieben,
//! Umbenennen, Special-Workspace) stehen hier als Lua-String-Bausteine, damit Daemon und
//! CLI dieselben Calls erzeugen (Hyprland 0.57.2, im Quelltext und zur Laufzeit geprueft).

use crate::hypr::{MonitorInfo, WorkspaceInfo};
use crate::roles::{self, RolePlan};

/// Ein Workspace in der Ansicht.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceEntry {
    /// Hyprland-ID — bleibt die ID, auch wenn der Workspace umbenannt wurde.
    pub id: i32,
    /// Die Adresse für Selector und Lua-Calls (`addressableName()`): „11", „Arbeit",
    /// „special:x". Die verlässliche Kennung — auch `id` ist bei benannten Workspaces
    /// nicht stabil (er fehlt ganz).
    pub address: String,
    /// Workspace-Typ (`type` im JSON): „normal" oder „special".
    pub wtype: String,
    /// Anzeigename: der Name des Workspaces, sonst die Nummer.
    pub label: String,
    /// Liegt der Workspace auf dem Ausgang **und** ist er dort der aktive?
    pub active: bool,
    /// Belegt: Fenster offen, oder der Workspace gilt als der aktive des Ausgangs
    /// (bei `focused_output_only` zaehlt ein aktiver Workspace auch auf anderen
    /// Ausgaengen als belegt).
    pub occupied: bool,
    /// Anzahl offener Fenster.
    pub windows: usize,
}

/// Die Workspaces eines Ausgangs, nach seiner Rolle gruppiert.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceGroup {
    /// Die Rolle, die diesen Ausgangtraegt (`main`, `left`, …).
    pub role: String,
    /// Der Ausgangsname.
    pub output: String,
    /// Die Workspaces des Ausgangs, aufsteigend nach ID (benannte und Special-Workspaces
    /// stehen vor den nummerierten).
    pub workspaces: Vec<WorkspaceEntry>,
}

/// Die Optionen aus `[workspaces]`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceOptions {
    pub hide_empty: bool,
    pub labels_only_when_occupied: bool,
    /// 0 = unbegrenzt.
    pub max_label_chars: usize,
    /// Nur der fokussierte Ausgang hebt seinen aktiven Workspace hervor.
    pub focused_output_only: bool,
}

impl Default for WorkspaceOptions {
    fn default() -> Self {
        Self {
            hide_empty: false,
            labels_only_when_occupied: true,
            max_label_chars: 0,
            focused_output_only: true,
        }
    }
}

impl WorkspaceOptions {
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self {
            hide_empty: config.workspaces.hide_empty_workspaces(),
            labels_only_when_occupied: config.workspaces.labels_only_when_occupied(),
            max_label_chars: config.workspaces.max_label_chars(),
            focused_output_only: config.workspaces.focused_output_only(),
        }
    }
}

/// Der Label-Text eines Workspaces: Name, sonst Nummer oder Adresse; gekuerzt, wenn kein
/// Name gesetzt ist und `max_label_chars` begrenzt (numerische Labels bleiben, wie sie
/// sind).
fn label_for(workspace: &WorkspaceInfo, options: &WorkspaceOptions, occupied_or_active: bool) -> String {
    let base = if workspace.name.is_empty() {
        workspace
            .id
            .map(|id| id.to_string())
            .unwrap_or_else(|| workspace.address.clone())
    } else {
        workspace.name.clone()
    };
    let limited = if options.max_label_chars == 0 {
        base
    } else {
        // Nur nicht-numerische Labels werden gekuerzt — die Nummer bleibt vollstaendig.
        let numeric = base.chars().all(|c| c.is_ascii_digit());
        if numeric || base.chars().count() <= options.max_label_chars {
            base
        } else {
            base.chars().take(options.max_label_chars).collect()
        }
    };
    if options.labels_only_when_occupied && !occupied_or_active {
        String::new()
    } else {
        limited
    }
}

/// Die Ansicht: je Rolle und Ausgang die Workspaces, mit den Optionen angewandt.
///
/// Gruppen entstehen aus der Rollenvergabe: jede Rolle mit einem Ausgang. Ein Ausgang
/// ohne Workspace liefert eine leere Gruppe.
///
/// **Special-Workspaces tauchen nicht in den Gruppen auf** — sie liegen nicht auf einem
/// Ausgang der Rollenvergabe, sondern werden auf dem fokussierten Ausgang ein- und
/// ausgeschaltet (`toggle_special`). `id` fehlt ihnen im `j/workspaces`-JSON; der
/// Builder überspringt sie, damit die Liste nicht bricht.
pub fn build(
    plan: &RolePlan,
    monitors: &[MonitorInfo],
    workspaces: &[WorkspaceInfo],
    options: &WorkspaceOptions,
) -> Vec<WorkspaceGroup> {
    // Anzeigereihenfolge: `main`, `left`, `right`, dann die weiteren Rollen aus der
    // Config, `internal` zuletzt.
    let mut groups: Vec<WorkspaceGroup> = Vec::new();
    for (role, output) in role_display_order(plan) {
        let monitor = monitors.iter().find(|m| m.name == *output);
        let focused = monitor.map(|m| m.focused).unwrap_or(false);
        let visible: Vec<WorkspaceEntry> = workspaces
            .iter()
            // Special-Workspaces haben keine Nummer und keine Rolle — uebersprungen.
            .filter(|w| w.wtype != "special")
            .filter(|w| w.monitor == *output)
            .map(|w| {
                let active = monitor
                    .and_then(|m| m.active_workspace.as_ref())
                    // Die Adresse ist die verlässliche Kennung — auch wenn der
                    // Workspace umbenannt ist oder (bei nummernlosen) keine `id` hat.
                    .map(|a| !w.address.is_empty() && a.address == w.address)
                    .unwrap_or(false);
                // Bei `focused_output_only` gilt der aktive Workspace nur auf dem
                // fokussierten Ausgang als „aktiv"; andere Ausgaenge zeigen ihn als belegt.
                let counts_active = active && !(options.focused_output_only && !focused);
                let occupied =
                    w.windows > 0 || (options.focused_output_only && !focused && active);
                let label = label_for(w, options, occupied || counts_active);
                // `hide_empty` blendet leere, nicht belegte und nicht aktive aus.
                (
                    w.id.unwrap_or(0),
                    WorkspaceEntry {
                        id: w.id.unwrap_or(0),
                        address: w.address.clone(),
                        wtype: w.wtype.clone(),
                        label,
                        active: counts_active,
                        occupied,
                        windows: w.windows,
                    },
                    !(options.hide_empty && w.windows == 0 && !occupied && !active),
                )
            })
            .filter(|(_, _, visible)| *visible)
            .map(|(_, entry, _)| entry)
            .collect();
        let mut workspaces = visible;
        workspaces.sort_by_key(|entry| (entry.id != 0, entry.id));
        groups.push(WorkspaceGroup {
            role: role.clone(),
            output: output.clone(),
            workspaces,
        });
    }
    groups
}

/// Die Rollen in Anzeigereihenfolge: `main`, `left`, `right`, dann die weiteren aus der
/// Config (alphabetisch), `internal` zuletzt — wie die Reihenfolge in `roles::assign`.
fn role_display_order(plan: &RolePlan) -> Vec<(String, String)> {
    let rank = |role: &str| match role {
        "main" => 0,
        "left" => 1,
        "right" => 2,
        "internal" => 100,
        _ => 50,
    };
    let mut ordered: Vec<(&String, &String)> = plan.by_role.iter().collect();
    ordered.sort_by_key(|(role, _)| (rank(role), *role));
    ordered
        .into_iter()
        .map(|(role, output)| (role.clone(), output.clone()))
        .collect()
}

/// Wechsle auf den Workspace — auf seinem eigenen Ausgang, ohne `on_current_monitor`.
/// `address` ist die Kennung: eine Nummer („11"), ein Name („Arbeit") oder eine
/// Adresse wie Hyprland sie in `j/workspaces` nennt („special:x").
pub fn focus_call(address: &str) -> String {
    format!(
        "hl.dsp.focus({{ workspace = \"{}\" }})",
        lua_string(address)
    )
}

/// Verschiebe einen Workspace auf einen anderen Ausgang.
pub fn move_call(address: &str, monitor: &str) -> String {
    roles::workspace_move_call(address, monitor)
}

/// Benenne einen Workspace um.
pub fn rename_call(address: &str, name: &str) -> String {
    format!(
        "hl.dsp.workspace.rename({{ workspace = \"{}\", name = \"{}\" }})",
        lua_string(address),
        lua_string(name)
    )
}

/// Den Special-Workspace des fokussierten Ausgangs umschalten.
pub fn toggle_special_call() -> String {
    "hl.dsp.workspace.toggle_special(\"\")".to_string()
}

/// Ein Lua-String — wie in `roles`.
fn lua_string(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Die Antwort eines Dispatchers gilt als Fehler, wenn sie mit `error` oder `warning`
/// beginnt (Hyprland antwortet bei „Workspace nicht gefunden" mit `warning: …`).
pub fn dispatch_failed(reply: &str) -> bool {
    reply.trim_start().starts_with("error") || reply.trim_start().starts_with("warning")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::hypr::ActiveWorkspace;

    fn config(text: &str) -> Config {
        Config::parse(text, std::path::Path::new("/tmp/ws.toml")).expect("Testconfig")
    }

    fn monitor(name: &str, focused: bool, active: Option<i32>) -> MonitorInfo {
        MonitorInfo {
            id: 1,
            name: name.into(),
            make: String::new(),
            model: String::new(),
            serial: String::new(),
            description: String::new(),
            width: 1920,
            height: 1080,
            refresh_rate: 60.0,
            x: 0,
            y: 0,
            transform: 0,
            scale: 1.0,
            disabled: false,
            vrr: false,
            dpms: true,
            available_modes: Vec::new(),
            focused,
            active_workspace: active.map(|id| ActiveWorkspace {
                id: Some(id),
                name: id.to_string(),
                address: id.to_string(),
            }),
        }
    }

    fn workspace(id: i32, name: &str, monitor: &str, windows: usize) -> WorkspaceInfo {
        WorkspaceInfo {
            id: Some(id),
            address: id.to_string(),
            wtype: "normal".into(),
            name: name.into(),
            monitor: monitor.into(),
            windows,
        }
    }

    /// Ein Special-Workspace, wie ihn Hyprland meldet: **ohne** `id`.
    fn special_workspace(name: &str, monitor: &str, windows: usize) -> WorkspaceInfo {
        WorkspaceInfo {
            id: None,
            address: "special:special".into(),
            wtype: "special".into(),
            name: name.into(),
            monitor: monitor.into(),
            windows,
        }
    }

    fn candidate(name: &str, make: &str) -> crate::roles::Candidate {
        crate::roles::Candidate {
            name: name.into(),
            make: make.into(),
            model: String::new(),
            serial: String::new(),
            width: 1920,
            height: 1080,
        }
    }

    fn plan() -> RolePlan {
        let config = config("[[output]]\nmake = \"LG\"\nrole = \"main\"\n");
        roles::assign(&config, &[candidate("DP-7", "LG")])
    }

    fn options(hide_empty: bool, labels_only: bool, max_chars: usize, focus_only: bool) -> WorkspaceOptions {
        WorkspaceOptions {
            hide_empty,
            labels_only_when_occupied: labels_only,
            max_label_chars: max_chars,
            focused_output_only: focus_only,
        }
    }

    #[test]
    fn the_preset_numbering_groups_the_workspaces_by_role() {
        let config = config("[[output]]\nmake = \"LG\"\n");
        let plan = roles::assign(&config, &[candidate("DP-7", "LG")]);
        let monitors = vec![monitor("DP-7", true, Some(11))];
        let workspaces = vec![
            workspace(1, "1", "DP-7", 0),
            workspace(11, "11", "DP-7", 0),
        ];
        let groups = build(&plan, &monitors, &workspaces, &options(true, true, 0, true));
        assert_eq!(groups.len(), 1);
        let main = &groups[0];
        assert_eq!(main.role, "main");
        assert_eq!(main.output, "DP-7");
        // `hide_empty` blendet die leeren aus; der aktive bleibt sichtbar.
        let ids: Vec<i32> = main.workspaces.iter().map(|w| w.id).collect();
        assert_eq!(ids, vec![11]);
    }

    #[test]
    fn hide_empty_hides_only_unoccupied_and_inactive() {
        let plan = plan();
        let monitors = vec![monitor("DP-7", true, Some(11))];
        let workspaces = vec![
            workspace(1, "1", "DP-7", 0),
            workspace(11, "11", "DP-7", 1),
            workspace(12, "12", "DP-7", 0),
        ];
        let hidden = build(&plan, &monitors, &workspaces, &options(true, true, 0, true));
        let ids: Vec<i32> = hidden[0].workspaces.iter().map(|w| w.id).collect();
        assert_eq!(ids, vec![11], "nur der belegte Workspace bleibt");
        let shown = build(&plan, &monitors, &workspaces, &options(false, true, 0, true));
        let ids: Vec<i32> = shown[0].workspaces.iter().map(|w| w.id).collect();
        assert_eq!(ids, vec![1, 11, 12], "ohne hide_empty bleiben alle");
    }

    #[test]
    fn labels_only_when_occupied_blanks_the_label_but_keeps_the_id() {
        let plan = plan();
        let monitors = vec![monitor("DP-7", true, Some(11))];
        let workspaces = vec![workspace(1, "1", "DP-7", 0)];
        let groups = build(&plan, &monitors, &workspaces, &options(false, true, 0, true));
        let entry = &groups[0].workspaces[0];
        assert_eq!(entry.id, 1);
        assert_eq!(entry.label, "", "unbelegt: kein Label");
        let groups = build(&plan, &monitors, &workspaces, &options(false, false, 0, true));
        assert_eq!(groups[0].workspaces[0].label, "1");
    }

    #[test]
    fn focused_output_only_marks_the_active_workspace_on_other_outputs() {
        // Zwei Ausgaenge, zwei Rollen: DP-7 (main, nicht fokussiert, aktiv 11),
        // DP-8 (left, fokussiert, aktiv 1).
        let config = config(
            "[[output]]\nmake = \"LG\"\nrole = \"main\"\n\n[[output]]\nmake = \"Other\"\nrole = \"left\"\n",
        );
        let plan = roles::assign(&config, &[candidate("DP-7", "LG"), candidate("DP-8", "Other")]);
        let monitors = vec![monitor("DP-7", false, Some(11)), monitor("DP-8", true, Some(1))];
        let workspaces = vec![workspace(11, "11", "DP-7", 0), workspace(1, "1", "DP-8", 0)];
        let groups = build(&plan, &monitors, &workspaces, &options(false, true, 0, true));
        // DP-7 haelt 11 als aktiv (nicht fokussiert, also „belegt", nicht „aktiv").
        let entry = groups
            .iter()
            .flat_map(|g| g.workspaces.iter())
            .find(|w| w.id == 11)
            .unwrap();
        assert!(entry.occupied);
        assert!(!entry.active);
        // DP-8 ist fokussiert: sein aktiver Workspace ist aktiv.
        let entry = groups
            .iter()
            .flat_map(|g| g.workspaces.iter())
            .find(|w| w.id == 1)
            .unwrap();
        assert!(entry.active);
        assert!(!entry.occupied);
    }

    #[test]
    fn max_label_chars_truncates_non_numeric_labels_only() {
        let plan = plan();
        let monitors = vec![monitor("DP-7", true, Some(11))];
        let workspaces = vec![
            workspace(11, "Arbeit", "DP-7", 1),
            workspace(12, "12", "DP-7", 1),
        ];
        let groups = build(&plan, &monitors, &workspaces, &options(true, false, 3, true));
        let entry = groups[0].workspaces.iter().find(|w| w.id == 11).unwrap();
        assert_eq!(entry.label, "Arb", "nicht-numerisch wird gekuerzt");
        let entry = groups[0].workspaces.iter().find(|w| w.id == 12).unwrap();
        assert_eq!(entry.label, "12", "numerisch bleibt vollstaendig");
    }

    #[test]
    fn the_call_strings_match_the_measured_hyprland_calls() {
        assert_eq!(focus_call("11"), "hl.dsp.focus({ workspace = \"11\" })");
        assert_eq!(
            move_call("11", "DP-7"),
            "hl.dsp.workspace.move({ workspace = \"11\", monitor = \"DP-7\" })"
        );
        assert_eq!(
            rename_call("11", "Arbeit"),
            "hl.dsp.workspace.rename({ workspace = \"11\", name = \"Arbeit\" })"
        );
        // Adresse, nicht Nummer: benannte Workspaces haben keine `id`.
        assert_eq!(
            focus_call("Arbeit"),
            "hl.dsp.focus({ workspace = \"Arbeit\" })"
        );
        assert_eq!(toggle_special_call(), "hl.dsp.workspace.toggle_special(\"\")");
    }

    #[test]
    fn dispatcher_replies_are_checked_for_error_and_warning() {
        assert!(dispatch_failed("error: kaputt"));
        assert!(dispatch_failed("warning: =[C]:-1: hl.workspace.rename: no such workspace"));
        assert!(!dispatch_failed("ok"));
        assert!(!dispatch_failed("ok\n"));
    }

    #[test]
    fn the_config_options_reach_the_builder() {
        let config = config(
            "[workspaces]\nenabled = true\nmax_label_chars = 5\nhide_empty_workspaces = false\n",
        );
        let options = WorkspaceOptions::from_config(&config);
        assert_eq!(options.max_label_chars, 5);
        assert!(!options.hide_empty);
        // Der Abschnitt ist aktiv — die CLI- und GUI-Pfade schalten danach.
        assert!(config.workspaces.enabled());
    }

    #[test]
    fn a_group_stays_visible_when_its_output_has_no_workspaces() {
        let plan = plan();
        let monitors = vec![monitor("DP-7", true, None)];
        let groups = build(&plan, &monitors, &[], &options(true, true, 0, true));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].output, "DP-7");
        assert!(groups[0].workspaces.is_empty());
    }

    #[test]
    fn special_workspaces_are_skipped_but_the_list_survives() {
        // Blocker a: ein Special-Workspace hat kein `id` — die Liste bricht nicht.
        let plan = plan();
        let monitors = vec![monitor("DP-7", true, Some(11))];
        let workspaces = vec![
            workspace(11, "11", "DP-7", 0),
            special_workspace("special", "DP-7", 1),
        ];
        let groups = build(&plan, &monitors, &workspaces, &options(false, false, 0, true));
        let ids: Vec<i32> = groups[0].workspaces.iter().map(|w| w.id).collect();
        assert_eq!(ids, vec![11], "nur der nummerierte Workspace taucht auf");
    }

    #[test]
    fn named_workspaces_without_id_are_listed_by_address() {
        // Blocker a/b: ein benannter Workspace hat keine `id`, wird aber über seine
        // Adresse geführt und bleibt adressierbar.
        let plan = plan();
        let monitors = vec![monitor("DP-7", true, Some(11))];
        let workspaces = vec![WorkspaceInfo {
            id: None,
            address: "Arbeit".into(),
            wtype: "normal".into(),
            name: "Arbeit".into(),
            monitor: "DP-7".into(),
            windows: 1,
        }];
        let groups = build(&plan, &monitors, &workspaces, &options(false, false, 0, true));
        let entry = &groups[0].workspaces[0];
        assert_eq!(entry.id, 0, "ohne Nummer: 0");
        assert_eq!(entry.address, "Arbeit");
        assert_eq!(entry.label, "Arbeit");
        assert_eq!(entry.windows, 1);
    }
}