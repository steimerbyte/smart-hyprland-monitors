//! Rollen an Ausgaengen und die Workspace-Zuordnung zur Laufzeit.
//!
//! Die Zuordnung wird **ueber die Identitaet** (make/model/serial) getroffen, nicht ueber
//! den Namen: eine Neu-Enumeration (DP-5 -> DP-7) aendert dann nichts an der Rolle.
//!
//! - `assign` verteilt die Rollen: die Regel beansprucht eine Rolle (`role = "left"`),
//!   bei mehreren Beanspruchern gewinnt die groesste Flaeche, die uebrigen rutschen in
//!   die naechste Rolle der Reihe.
//! - `workspace_targets` rechnet daraus die Zielzuordnung Workspace -> Ausgang.
//! - `sync_workspaces` schreibt die Regeln zur Laufzeit und zieht vorhandene Workspaces
//!   nach — aber nur, wenn sich etwas geaendert hat.

use std::collections::{BTreeMap, BTreeSet};

use crate::config::{Config, HeadId};
use crate::engine::is_internal;
use crate::hypr::Ipc;

/// Die Rollen in der Reihenfolge, in der sie vergeben werden.
pub const ROLE_ORDER: &[&str] = &["main", "left", "right", "internal"];

/// Ein Ausgang, wie er fuer die Rollenvergabe gebraucht wird.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub name: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// Breite in Pixeln (aktuell oder bevorzugt).
    pub width: i32,
    /// Hoehe in Pixeln (aktuell oder bevorzugt).
    pub height: i32,
}

impl Candidate {
    pub fn head_id(&self) -> HeadId {
        HeadId {
            name: self.name.clone(),
            make: self.make.clone(),
            model: self.model.clone(),
            serial: self.serial.clone(),
        }
    }

    /// Die Flaeche — sie entscheidet, wer bei gleicher Rolle gewinnt.
    pub fn area(&self) -> i64 {
        i64::from(self.width.max(0)) * i64::from(self.height.max(0))
    }

    /// Das interne Panel (eDP/LVDS/DSI).
    pub fn internal(&self) -> bool {
        is_internal(&self.name)
    }
}

/// Die Rollenvergabe.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RolePlan {
    /// Rolle -> Ausgangsname.
    pub by_role: BTreeMap<String, String>,
    /// Ausgangsname -> Rolle.
    pub of_output: BTreeMap<String, String>,
    /// Ausgaenge ohne Regel — automatisch platziert (N+1).
    pub auto: BTreeSet<String>,
}

impl RolePlan {
    fn set(&mut self, candidate: &Candidate, role: &str) {
        self.by_role.insert(role.to_string(), candidate.name.clone());
        self.of_output.insert(candidate.name.clone(), role.to_string());
    }

    /// Die Rolle eines Ausgangs.
    pub fn role_of(&self, output: &str) -> Option<&str> {
        self.of_output.get(output).map(String::as_str)
    }

    /// Der Ausgang einer Rolle.
    pub fn output_of(&self, role: &str) -> Option<&str> {
        self.by_role.get(role).map(String::as_str)
    }

    /// Wurde der Ausgang automatisch platziert (N+1)?
    pub fn is_auto(&self, output: &str) -> bool {
        self.auto.contains(output)
    }
}

/// Die Reihenfolge, in der die Rollen vergeben werden.
///
/// `main`, `left`, `right` — danach die weiteren Rollen aus `[workspaces]`
/// (alphabetisch), damit ein vierter Monitor eine Rolle aus der Config bekommt.
/// `internal` steht am Ende: es ist dem internen Panel vorbehalten.
fn role_chain(config: &Config) -> Vec<String> {
    let mut chain: Vec<String> = ["main", "left", "right"]
        .iter()
        .map(|r| r.to_string())
        .collect();
    let mut extra: Vec<String> = config
        .workspaces
        .roles()
        .into_iter()
        .filter(|role| !ROLE_ORDER.contains(&role.as_str()))
        .collect();
    extra.sort();
    chain.extend(extra);
    chain.push("internal".to_string());
    chain
}

/// Die naechste freie Rolle in der Reihe — `after` schraenkt die Suche ein.
fn next_free(chain: &[String], used: &BTreeSet<String>, after: Option<&str>) -> Option<String> {
    let start = match after {
        Some(role) => chain
            .iter()
            .position(|r| r == role)
            .map(|index| index + 1)
            .unwrap_or(0),
        None => 0,
    };
    chain[start..].iter().find(|role| !used.contains(*role)).cloned()
}

/// Die Rollenvergabe fuer die angeschlossenen Ausgaenge.
///
/// 1. Eine Regel mit `role` beansprucht ihre Rolle — nach Identitaet, damit eine
///    Neu-Enumeration sie nicht verliert.
/// 2. Beanspruchen mehrere Ausgaenge dieselbe Rolle, gewinnt der mit der groessten
///    Flaeche; die uebrigen rutschen in die naechste Rolle der Reihe.
/// 3. Ohne Anspruch: `main` bekommt der groesste **externe** Ausgang (das Panel ist
///    nur dann `main`, wenn es gar keinen externen gibt — so wie es die Hyprland-Config
///    rechnet), danach nimmt das Panel `internal`, der Rest die Reihe in der
///    Namensreihenfolge.
pub fn assign(config: &Config, candidates: &[Candidate]) -> RolePlan {
    let mut plan = RolePlan::default();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let chain = role_chain(config);

    // 1. Anspruch aus den Regeln.
    let mut claims: BTreeMap<String, Vec<&Candidate>> = BTreeMap::new();
    let mut pool: Vec<&Candidate> = Vec::new();
    for candidate in candidates {
        let role = config
            .rule_for(&candidate.head_id())
            .and_then(|rule| rule.role.clone());
        match role {
            Some(role) => claims.entry(role).or_default().push(candidate),
            None => pool.push(candidate),
        }
    }

    // 2. Je Rolle gewinnt die groesste Flaeche, der Name entscheidet bei Gleichstand.
    let mut demoted: Vec<(&Candidate, String)> = Vec::new();
    for (role, mut list) in claims {
        list.sort_by(|a, b| b.area().cmp(&a.area()).then_with(|| a.name.cmp(&b.name)));
        let mut iter = list.into_iter();
        if let Some(winner) = iter.next() {
            plan.set(winner, &role);
            used.insert(role.clone());
        }
        for loser in iter {
            demoted.push((loser, role.clone()));
        }
    }

    // 3. Die Absteiger rutschen in die naechste Rolle nach der beanspruchten.
    demoted.sort_by(|a, b| {
        let rank = |role: &str| {
            chain
                .iter()
                .position(|r| r == role)
                .unwrap_or(usize::MAX)
        };
        rank(&a.1).cmp(&rank(&b.1)).then_with(|| a.0.name.cmp(&b.0.name))
    });
    let mut extra = 0;
    for (candidate, claimed) in demoted {
        let role = match next_free(&chain, &used, Some(&claimed)) {
            Some(role) => role,
            None => loop {
                extra += 1;
                let role = format!("extra{extra}");
                if !used.contains(&role) {
                    break role;
                }
            },
        };
        plan.set(candidate, &role);
        used.insert(role);
    }

    // 4. Der Pool: "main" an den groessten externen Ausgang.
    pool.sort_by(|a, b| a.name.cmp(&b.name));
    if !used.contains("main") {
        let mut best: Option<usize> = None;
        for (index, candidate) in pool.iter().enumerate() {
            if candidate.internal() {
                continue;
            }
            match best {
                None => best = Some(index),
                Some(current) => {
                    let other = pool[current];
                    if candidate.area() > other.area()
                        || (candidate.area() == other.area() && candidate.name < other.name)
                    {
                        best = Some(index);
                    }
                }
            }
        }
        // Nur das Panel uebrig **und** gar kein externer Ausgang — dann ist es der
        // Hauptausgang (das Undock). Sonst bleibt die Rolle frei: sie gehoert einem
        // externen Ausgang, und der Owner kann sie mit `role` festnageln.
        let has_external = candidates.iter().any(|candidate| !candidate.internal());
        let best = best.or(if has_external {
            None
        } else {
            pool.first().map(|_| 0)
        });
        if let Some(index) = best {
            let candidate = pool.remove(index);
            plan.set(candidate, "main");
            used.insert("main".to_string());
        }
    }
    // Das interne Panel nimmt "internal" — sofern die Rolle frei ist.
    if let Some(index) = pool.iter().position(|candidate| candidate.internal())
        && !used.contains("internal")
    {
        let panel = pool.remove(index);
        plan.set(panel, "internal");
        used.insert("internal".to_string());
    }
    // Der Rest der Reihe nach — "internal" bleibt dem Panel vorbehalten.
    let free_chain: Vec<String> = chain
        .iter()
        .filter(|role| role.as_str() != "internal")
        .cloned()
        .collect();
    for candidate in pool {
        let role = match next_free(&free_chain, &used, None) {
            Some(role) => role,
            None => loop {
                extra += 1;
                let role = format!("extra{extra}");
                if !used.contains(&role) {
                    break role;
                }
            },
        };
        plan.set(candidate, &role);
        used.insert(role);
    }

    // Ausgaenge ohne Regel sind automatisch platziert (N+1).
    for candidate in candidates {
        if config.rule_for(&candidate.head_id()).is_none() {
            plan.auto.insert(candidate.name.clone());
        }
    }
    plan
}

/// Die Zielzuordnung: Workspace-Nummer -> Ausgangsname.
///
/// Die Nummerierung kommt aus `[workspaces]`; ohne Abschnitt gilt die Vorgabe.
pub fn workspace_targets(config: &Config, plan: &RolePlan) -> BTreeMap<String, String> {
    let mut targets = BTreeMap::new();
    for (role, numbers) in config.workspaces.map() {
        let Some(output) = plan.output_of(&role) else {
            continue;
        };
        for number in numbers {
            targets.insert(number.to_string(), output.to_string());
        }
    }
    targets
}

/// Was beim letzten Abgleich geschrieben wurde.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncReport {
    /// Regeln, die neu geschrieben wurden: (Workspace, Ausgang).
    pub written: Vec<(String, String)>,
    /// Vorhandene Workspaces, die verschoben wurden: (Workspace, Ausgang).
    pub moved: Vec<(String, String)>,
    /// Workspaces, die es noch nicht gibt — die Regel legt sie an.
    pub missing: Vec<String>,
}

impl SyncReport {
    pub fn changed(&self) -> bool {
        !self.written.is_empty() || !self.moved.is_empty()
    }
}

/// Die Regel fuer einen Workspace auf einem Ausgang.
///
/// `persistent = true` ist wichtig: nur dann legt Hyprland den Workspace an und zieht
/// vorhandene nach. Das Feld ersetzt beim Zusammenfuehren nur den Monitor — `default` und
/// `persistent` der Config-Regel bleiben erhalten.
pub fn workspace_rule_call(workspace: &str, monitor: &str) -> String {
    format!(
        "hl.workspace_rule({{ workspace = \"{}\", monitor = \"{}\", persistent = true }})",
        lua_string(workspace),
        lua_string(monitor)
    )
}

/// Den Workspace auf den Ausgang verschieben (bestehender Workspace).
pub fn workspace_move_call(workspace: &str, monitor: &str) -> String {
    format!(
        "hl.dsp.workspace.move({{ workspace = \"{}\", monitor = \"{}\" }})",
        lua_string(workspace),
        lua_string(monitor)
    )
}

/// Ein Lua-String — Anfuehrungszeichen und Backslashes werden escaped.
fn lua_string(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Die Workspace-Zuordnung zur Laufzeit durchsetzen.
///
/// Geschrieben wird nur, was sich aendert: eine Regel, deren Monitor vom Ziel abweicht,
/// und ein Workspace, der auf einem anderen Ausgang liegt. Das verhindert Reload-Schleifen
/// und Bewegungen ohne Grund.
///
/// Der Rueckweg (`hl.dsp.reload_config()`) wird nicht gebraucht: `hl.workspace_rule`
/// setzt die Regel, und `hl.dsp.workspace.move` zieht den Workspace nach. Beides ist
/// gemessen (Hyprland 0.57.2, 2026-12-06).
pub fn sync_workspaces(ipc: &Ipc, targets: &BTreeMap<String, String>) -> Result<SyncReport, String> {
    let mut report = SyncReport::default();
    if targets.is_empty() {
        return Ok(report);
    }

    // 1. Die Regeln: nur schreiben, wo der Monitor vom Ziel abweicht.
    let rules = ipc.workspace_rules()?;
    for (workspace, monitor) in targets {
        let current = rules
            .iter()
            .find(|rule| rule.enabled && rule.workspace == *workspace)
            .map(|rule| rule.monitor.clone());
        if current.as_deref() == Some(monitor.as_str()) {
            continue;
        }
        ipc.eval(&workspace_rule_call(workspace, monitor))?;
        report.written.push((workspace.clone(), monitor.clone()));
    }

    // 2. Die vorhandenen Workspaces nachziehen.
    //
    // Die Zuordnung steht auf Nummern (`targets`). Ein Special-Workspace hat keine Nummer
    // und ist damit nie gemeint; ein benannter normaler Workspace hat keine Nummer, die im
    // `[workspaces]`-Verzeichnis stünde — beide werden übersprungen. `id` bleibt die
    // Quelle, weil die Nummerierung nur aus Nummern besteht; `address` ist für Nummern
    // gleichwertig („11" == id 11).
    let workspaces = ipc.workspaces()?;
    for workspace in &workspaces {
        let Some(id) = workspace.id else { continue };
        let Some(target) = targets.get(&id.to_string()) else {
            continue;
        };
        if workspace.monitor == *target {
            continue;
        }
        let reply = ipc.dispatch(&workspace_move_call(&id.to_string(), target))?;
        if reply.trim_start().starts_with("warning") {
            // "Workspace not found" — der Workspace ist zwischenzeitlich weg.
            report.missing.push(id.to_string());
            continue;
        }
        report.moved.push((id.to_string(), target.clone()));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn config(text: &str) -> Config {
        Config::parse(text, Path::new("/tmp/roles.toml")).expect("Testconfig muss gueltig sein")
    }

    fn candidate(name: &str, make: &str, model: &str, serial: &str, w: i32, h: i32) -> Candidate {
        Candidate {
            name: name.into(),
            make: make.into(),
            model: model.into(),
            serial: serial.into(),
            width: w,
            height: h,
        }
    }

    #[test]
    fn the_role_survives_a_renaming_of_the_output() {
        // DP-5 wurde zu DP-7 — make/model/serial sind gleich, die Rolle muss es auch.
        let config = config(
            r#"
[[output]]
make = "LG Electronics"
model = "22EA63"
serial = "0x01010101"
role = "left"
"#,
        );
        let before = candidate("DP-5", "LG Electronics", "22EA63", "0x01010101", 1920, 1080);
        let after = candidate("DP-7", "LG Electronics", "22EA63", "0x01010101", 1920, 1080);
        let plan = assign(&config, &[before]);
        assert_eq!(plan.role_of("DP-5"), Some("left"));
        let plan = assign(&config, &[after]);
        assert_eq!(plan.role_of("DP-7"), Some("left"));
        assert_eq!(plan.output_of("left"), Some("DP-7"));
    }

    #[test]
    fn the_larger_output_wins_and_the_other_moves_to_the_next_role() {
        let config = config(
            r#"
[[output]]
make = "LG Electronics"
model = "22EA63"
role = "left"

[[output]]
make = "Microstep"
model = "MSI"
role = "left"
"#,
        );
        let small = candidate("DP-7", "LG Electronics", "22EA63", "", 1920, 1080);
        let big = candidate("HDMI-A-1", "Microstep", "MSI", "", 2560, 1440);
        let plan = assign(&config, &[small.clone(), big.clone()]);
        assert_eq!(plan.role_of("HDMI-A-1"), Some("left"));
        assert_eq!(plan.role_of("DP-7"), Some("right"));
    }

    #[test]
    fn the_same_role_is_decided_by_name_when_the_area_is_equal() {
        let config = config(
            r#"
[[output]]
make = "LG Electronics"
model = "22EA63"
role = "left"

[[output]]
make = "LG Electronics"
model = "LG FULL HD"
role = "left"
"#,
        );
        let a = candidate("DP-7", "LG Electronics", "22EA63", "", 1920, 1080);
        let b = candidate("DP-8", "LG Electronics", "LG FULL HD", "", 1920, 1080);
        let plan = assign(&config, &[a, b]);
        assert_eq!(plan.role_of("DP-7"), Some("left"));
        assert_eq!(plan.role_of("DP-8"), Some("right"));
    }

    #[test]
    fn the_internal_panel_keeps_its_own_role() {
        let config = config(
            r#"
[[output]]
make = "LG Electronics"
model = "22EA63"
role = "left"
"#,
        );
        let panel = candidate("eDP-1", "AU Optronics", "0x229E", "", 1920, 1080);
        let external = candidate("DP-7", "LG Electronics", "22EA63", "", 1920, 1080);
        let plan = assign(&config, &[panel.clone(), external]);
        assert_eq!(plan.role_of("eDP-1"), Some("internal"));
        assert_eq!(plan.role_of("DP-7"), Some("left"));
    }

    #[test]
    fn without_roles_the_biggest_external_output_is_main_and_the_rest_follows_by_name() {
        let config = config("[[output]]\nmake = \"LG Electronics\"\nmodel = \"22EA63\"\n");
        let small = candidate("DP-8", "LG Electronics", "LG FULL HD", "", 1920, 1080);
        let big = candidate("HDMI-A-1", "Microstep", "MSI", "", 2560, 1440);
        let other = candidate("DP-7", "LG Electronics", "22EA63", "", 1920, 1080);
        let panel = candidate("eDP-1", "AU Optronics", "0x229E", "", 1920, 1080);
        let plan = assign(&config, &[small, big, other, panel]);
        assert_eq!(plan.role_of("HDMI-A-1"), Some("main"));
        assert_eq!(plan.role_of("DP-7"), Some("left"));
        assert_eq!(plan.role_of("DP-8"), Some("right"));
        assert_eq!(plan.role_of("eDP-1"), Some("internal"));
    }

    #[test]
    fn an_output_without_a_rule_gets_a_role_and_is_marked_as_automatic() {
        let config = config("[[output]]\nmake = \"Microstep\"\nmodel = \"MSI\"\nrole = \"main\"\n");
        let known = candidate("HDMI-A-1", "Microstep", "MSI", "", 2560, 1440);
        let unknown = candidate("DP-9", "Dell", "U2720Q", "", 3840, 2160);
        let plan = assign(&config, &[known, unknown.clone()]);
        assert_eq!(plan.role_of("DP-9"), Some("left"));
        assert!(plan.is_auto("DP-9"));
        assert!(!plan.is_auto("HDMI-A-1"));
    }

    #[test]
    fn a_fourth_output_takes_the_next_role_from_the_workspace_section() {
        let config = config(
            r#"
[[output]]
make = "Microstep"
model = "MSI"
role = "main"

[workspaces]
main = [1]
left = [11]
right = [21]
extra = [41]
"#,
        );
        let outputs = vec![
            candidate("HDMI-A-1", "Microstep", "MSI", "", 2560, 1440),
            candidate("DP-7", "LG", "A", "", 1920, 1080),
            candidate("DP-8", "LG", "B", "", 1920, 1080),
            candidate("DP-9", "Dell", "C", "", 3840, 2160),
        ];
        let plan = assign(&config, &outputs);
        assert_eq!(plan.role_of("DP-9"), Some("extra"));
        let targets = workspace_targets(&config, &plan);
        assert_eq!(targets.get("41").map(String::as_str), Some("DP-9"));
    }

    #[test]
    fn the_default_numbering_is_used_when_the_section_is_missing() {
        let config = config("[[output]]\nmake = \"Microstep\"\nrole = \"main\"\n");
        let plan = assign(
            &config,
            &[
                candidate("HDMI-A-1", "Microstep", "MSI", "", 2560, 1440),
                candidate("DP-7", "LG", "A", "", 1920, 1080),
                candidate("DP-8", "LG", "B", "", 1920, 1080),
                candidate("eDP-1", "AU", "C", "", 1920, 1080),
            ],
        );
        let targets = workspace_targets(&config, &plan);
        assert_eq!(targets.get("1").map(String::as_str), Some("HDMI-A-1"));
        assert_eq!(targets.get("9").map(String::as_str), Some("HDMI-A-1"));
        assert_eq!(targets.get("11").map(String::as_str), Some("DP-7"));
        assert_eq!(targets.get("21").map(String::as_str), Some("DP-8"));
        assert_eq!(targets.get("31").map(String::as_str), Some("eDP-1"));
        assert_eq!(targets.len(), 18);
    }

    #[test]
    fn a_workspace_may_not_belong_to_two_roles() {
        let err = Config::parse(
            "[workspaces]\nmain = [1]\nleft = [1]\n",
            Path::new("/tmp/roles.toml"),
        )
        .unwrap_err();
        assert!(err.contains("Workspace 1"), "{err}");
    }

    #[test]
    fn the_lua_calls_quote_their_arguments() {
        let rule = workspace_rule_call("11", "DP-7");
        assert_eq!(
            rule,
            "hl.workspace_rule({ workspace = \"11\", monitor = \"DP-7\", persistent = true })"
        );
        let move_call = workspace_move_call("11", "DP-7");
        assert_eq!(
            move_call,
            "hl.dsp.workspace.move({ workspace = \"11\", monitor = \"DP-7\" })"
        );
    }
}
