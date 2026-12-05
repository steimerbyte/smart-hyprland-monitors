//! Regeln → gewuenschter Zustand, Vergleich mit dem Ist-Zustand, Anwenden und Pruefen.
//!
//! Ist-Zustand kommt aus Hyprland-IPC (`j/monitors`), nicht aus den Protokoll-Events:
//! Hyprland kuendigt eine angewandte Aenderung nicht zuverlaessig per Head-Event an
//! (M0: nach dem Apply trugen die Events die alten Werte).

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use crate::config::{Config, ModeSpec, Rule, parse_mode};
use crate::hypr::{Ipc, MonitorInfo};
use crate::state::{OutputState, StateFile};
use crate::wlr::{self, Client, HeadBase, HeadChange, HeadView, ModeSel, Status};

pub fn transform_name(raw: u32) -> String {
    match raw {
        0 => "normal",
        1 => "90",
        2 => "180",
        3 => "270",
        4 => "flipped",
        5 => "flipped-90",
        6 => "flipped-180",
        7 => "flipped-270",
        _ => "unbekannt",
    }
    .to_string()
}

pub fn change_from_rule(rule: &Rule) -> Result<HeadChange, String> {
    let mode = match &rule.mode {
        None => None,
        Some(text) => Some(match parse_mode(text)? {
            ModeSpec::Preferred => ModeSel::Preferred,
            ModeSpec::Size { width, height } => ModeSel::Size {
                width,
                height,
                refresh_mhz: rule.refresh.map(|hz| (hz * 1000.0).round() as i32),
            },
        }),
    };
    Ok(HeadChange {
        enabled: rule.enabled,
        mode,
        position: rule.position.map(|p| (p[0], p[1])),
        scale: rule.scale,
        transform: rule.transform.as_ref().map(|t| t.to_wlr()).transpose()?,
        vrr: rule.vrr,
    })
}

/// Was von `change` im Zustand `current` noch nicht stimmt. Leer heisst "passt".
pub fn unmet(change: &HeadChange, head: &HeadView, current: Option<&MonitorInfo>) -> Vec<String> {
    let mut out = Vec::new();
    let enabled_now = current.map(|m| !m.disabled).unwrap_or(false);
    if let Some(want) = change.enabled
        && want != enabled_now
    {
        out.push(format!("enabled {enabled_now} -> {want}"));
    }
    if !enabled_now {
        // Ausgeschaltet: Geometrie ist bedeutungslos.
        return out;
    }
    let Some(m) = current else {
        return out;
    };
    if let Some((x, y)) = change.position
        && (m.x, m.y) != (x, y)
    {
        out.push(format!("position {},{} -> {x},{y}", m.x, m.y));
    }
    if let Some(scale) = change.scale
        && (m.scale - scale).abs() > 0.001
    {
        out.push(format!("scale {} -> {scale}", m.scale));
    }
    if let Some(transform) = change.transform
        && m.transform != transform
    {
        out.push(format!(
            "transform {} -> {}",
            transform_name(m.transform),
            transform_name(transform)
        ));
    }
    if let Some(vrr) = change.vrr
        && m.vrr != vrr
    {
        out.push(format!("vrr {} -> {vrr}", m.vrr));
    }
    if let Some(sel) = &change.mode {
        match wlr::resolve_mode(head, sel) {
            Ok(mode) => {
                let same_size = (m.width, m.height) == (mode.width, mode.height);
                let same_rate = (m.mode_mhz() - mode.refresh_mhz).abs() <= 2;
                if !same_size || !same_rate {
                    out.push(format!(
                        "mode {}x{}@{:.3}Hz -> {}x{}@{:.3}Hz",
                        m.width,
                        m.height,
                        m.refresh_rate,
                        mode.width,
                        mode.height,
                        mode.refresh_mhz as f64 / 1000.0
                    ));
                }
            }
            Err(e) => out.push(format!("Modus nicht aufloesbar: {e}")),
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct PlanEntry {
    pub head: String,
    pub rule: Option<String>,
    pub change: HeadChange,
    pub unmet: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub entries: Vec<PlanEntry>,
}

impl Plan {
    pub fn needs_apply(&self) -> bool {
        self.entries.iter().any(|e| !e.unmet.is_empty())
    }

    /// Nur die Heads, an denen sich etwas aendern soll.
    pub fn changes(&self) -> HashMap<String, HeadChange> {
        self.entries
            .iter()
            .filter(|e| !e.unmet.is_empty())
            .map(|e| (e.head.clone(), e.change.clone()))
            .collect()
    }
}

/// Verschiebt das Layout so, dass seine linke obere Kante bei 0,0 liegt.
///
/// Damit gilt dieselbe Config mit und ohne Dock: steht nur das interne Panel allein,
/// wandert es von seiner Position im Verbund (z. B. 4720) nach 0,0.
pub fn layout_shift(config: &Config, heads: &[HeadView]) -> (i32, i32) {
    let internal_only = config.arrange.internal();
    let mut shift: Option<(i32, i32)> = None;
    for head in heads {
        if internal_only && !is_internal(&head.name) {
            continue;
        }
        let Some(rule) = config.rule_for(&head.head_id()) else {
            continue;
        };
        if rule.enabled == Some(false) {
            continue;
        }
        let Some([x, y]) = rule.position else {
            continue;
        };
        shift = Some(match shift {
            None => (x, y),
            Some((sx, sy)) => (sx.min(x), sy.min(y)),
        });
    }
    shift.unwrap_or((0, 0))
}

/// Internes Panel — eDP, LVDS und DSI sind die eingebauten Anschluesse.
pub fn is_internal(name: &str) -> bool {
    name.starts_with("eDP") || name.starts_with("LVDS") || name.starts_with("DSI")
}

pub fn plan(config: &Config, heads: &[HeadView], monitors: &[MonitorInfo]) -> Plan {
    let mut entries = Vec::new();
    let internal_only = config.arrange.internal();
    let (shift_x, shift_y) = layout_shift(config, heads);
    for head in heads {
        let Some(rule) = config.rule_for(&head.head_id()) else {
            entries.push(PlanEntry {
                head: head.name.clone(),
                rule: None,
                change: HeadChange::default(),
                unmet: Vec::new(),
            });
            continue;
        };
        let current = monitors.iter().find(|m| m.name == head.name);
        let (change, unmet) = match change_from_rule(rule) {
            Ok(mut change) => {
                if internal_only {
                    // "nur intern": die externen Ausgaenge aus, das Panel nach vorn.
                    change.enabled = Some(is_internal(&head.name));
                }
                if let Some((x, y)) = change.position {
                    change.position = Some((x - shift_x, y - shift_y));
                }
                let unmet = unmet(&change, head, current);
                (change, unmet)
            }
            Err(e) => (HeadChange::default(), vec![format!("Regel ungueltig: {e}")]),
        };
        entries.push(PlanEntry {
            head: head.name.clone(),
            rule: Some(rule.identity()),
            change,
            unmet,
        });
    }
    Plan { entries }
}

/// Aktuelle Werte fuer die Konfiguration: IPC ist massgeblich, das Protokoll der Fallback.
pub fn bases(heads: &[HeadView], monitors: &[MonitorInfo]) -> HashMap<String, HeadBase> {
    heads
        .iter()
        .map(|head| {
            let base = match monitors.iter().find(|m| m.name == head.name) {
                Some(m) => HeadBase {
                    enabled: !m.disabled,
                    position: (m.x, m.y),
                    transform: m.transform,
                    scale: m.scale,
                    vrr: m.vrr,
                },
                None => HeadBase {
                    enabled: head.enabled,
                    position: head.position,
                    transform: head.transform,
                    scale: head.scale,
                    vrr: head.vrr,
                },
            };
            (head.name.clone(), base)
        })
        .collect()
}

/// Liest den Ist-Zustand nach einer Aenderung: Hyprland wendet asynchron an.
pub fn read_settled(ipc: &Ipc) -> Result<Vec<MonitorInfo>, String> {
    std::thread::sleep(Duration::from_millis(150));
    ipc.monitors()
}

#[derive(Debug, Clone)]
pub struct Outcome {
    pub status: Status,
    pub requested: Vec<(String, Vec<String>)>,
    pub unmet: Vec<(String, Vec<String>)>,
}

impl Outcome {
    pub fn verified(&self) -> bool {
        self.unmet.is_empty() && self.status == Status::Succeeded
    }
}

pub fn apply_changes(
    client: &mut Client,
    ipc: &Ipc,
    changes: &HashMap<String, HeadChange>,
) -> Result<Outcome, String> {
    client.refresh()?;
    let heads = client.heads();
    let monitors = ipc.monitors()?;
    let bases = bases(&heads, &monitors);
    let status = client.apply(&bases, changes)?;

    let after = read_settled(ipc)?;
    let mut requested = Vec::new();
    let mut open_items = Vec::new();
    for (name, change) in changes {
        let Some(head) = heads.iter().find(|h| h.name == *name) else {
            open_items.push((name.clone(), vec!["Head existiert nicht mehr".to_string()]));
            continue;
        };
        let before = monitors.iter().find(|m| m.name == *name);
        let now = after.iter().find(|m| m.name == *name);
        requested.push((name.clone(), unmet(change, head, before)));
        let open = unmet(change, head, now);
        if !open.is_empty() {
            open_items.push((name.clone(), open));
        }
    }
    Ok(Outcome {
        status,
        requested,
        unmet: open_items,
    })
}

#[derive(Debug, Clone)]
pub struct Check {
    pub head: String,
    pub effective: bool,
    pub detail: String,
}

/// Prueft, ob wir der Manager sind, dessen Zustand Hyprland liest: eine minimale
/// Positionsaenderung setzen, zuruecklesen, sofort zuruecknehmen. Bleibt sie wirkungslos,
/// haelt ein anderer Manager die Eintraege — dann aendert die Probe auch nichts.
pub fn selfcheck(client: &mut Client, ipc: &Ipc, target: &str) -> Result<Check, String> {
    let before = ipc.monitors()?;
    let current = before
        .iter()
        .find(|m| m.name == target)
        .ok_or_else(|| format!("Pruefung: {target} nicht in j/monitors"))?;
    let origin = (current.x, current.y);
    let probe = (current.x, current.y + 1);

    let mut probe_changes = HashMap::new();
    probe_changes.insert(
        target.to_string(),
        HeadChange {
            position: Some(probe),
            ..Default::default()
        },
    );
    let probe_outcome = apply_changes(client, ipc, &probe_changes)?;
    let after = read_settled(ipc)?;
    let effective = after
        .iter()
        .find(|m| m.name == target)
        .map(|m| (m.x, m.y) == probe)
        .unwrap_or(false);

    let mut revert = HashMap::new();
    revert.insert(
        target.to_string(),
        HeadChange {
            position: Some(origin),
            ..Default::default()
        },
    );
    let revert_outcome = apply_changes(client, ipc, &revert)?;
    let restored = read_settled(ipc)?
        .iter()
        .find(|m| m.name == target)
        .map(|m| (m.x, m.y) == origin)
        .unwrap_or(false);

    let detail = format!(
        "{target}: Probe {},{} -> {},{} ({}), Antwort {}; Ruecknahme {} ({}), \
         wiederhergestellt: {restored}",
        origin.0,
        origin.1,
        probe.0,
        probe.1,
        if effective { "wirksam" } else { "wirkungslos" },
        probe_outcome.status.as_str(),
        revert_outcome.status.as_str(),
        if revert_outcome.unmet.is_empty() {
            "verifiziert"
        } else {
            "nicht verifiziert"
        }
    );
    Ok(Check {
        head: target.to_string(),
        effective,
        detail,
    })
}

/// Head fuer die Pruefung: bevorzugt ein Ausgang mit Regel und ohne Fenster.
pub fn pick_probe_head(config: &Config, heads: &[HeadView], ipc: &Ipc) -> Option<String> {
    let with_windows = ipc.monitors_with_windows().unwrap_or_default();
    let covered: Vec<&HeadView> = heads
        .iter()
        .filter(|h| config.rule_for(&h.head_id()).is_some())
        .collect();
    covered
        .iter()
        .find(|h| !with_windows.contains(&h.name))
        .or(covered.first())
        .map(|h| h.name.clone())
}

/// Prozesse, die typischerweise wlr-output-management benutzen — nur ein Hinweis fuer die
/// Meldung, die zuverlaessige Aussage kommt aus `selfcheck`.
pub fn suspected_managers() -> Vec<String> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else { continue };
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) else {
            continue;
        };
        let comm = comm.trim();
        if matches!(comm, "kanshi" | "wlr-randr" | "wayland-displays" | "shmd") {
            found.push(format!("{comm} (PID {pid})"));
        }
    }
    found.sort();
    found.dedup();
    found
}

pub fn build_state(
    heads: &[HeadView],
    monitors: &[MonitorInfo],
    config: &Config,
    effective: Option<bool>,
) -> StateFile {
    let outputs = heads
        .iter()
        .map(|head| {
            let current = monitors.iter().find(|m| m.name == head.name);
            OutputState {
                name: head.name.clone(),
                make: head.make.clone(),
                model: head.model.clone(),
                serial: head.serial.clone(),
                enabled: current.map(|m| !m.disabled).unwrap_or(head.enabled),
                mode: current.map(|m| format!("{}x{}", m.width, m.height)),
                refresh: current.map(|m| m.refresh_rate),
                position: current
                    .map(|m| [m.x, m.y])
                    .unwrap_or([head.position.0, head.position.1]),
                scale: current.map(|m| m.scale).unwrap_or(head.scale),
                transform: transform_name(current.map(|m| m.transform).unwrap_or(head.transform)),
                vrr: current.map(|m| m.vrr).unwrap_or(head.vrr),
                rule: config.rule_for(&head.head_id()).map(|r| r.identity()),
            }
        })
        .collect();
    StateFile::new(effective, outputs)
}

pub struct Reconcile {
    pub plan: Plan,
    pub outcome: Option<Outcome>,
    pub state: StateFile,
}

/// Regeln gegen den Ist-Zustand halten; schreibt immer den Zustand.
pub fn reconcile(
    client: &mut Client,
    ipc: &Ipc,
    config: &Config,
    state_path: &Path,
    effective: Option<bool>,
) -> Result<Reconcile, String> {
    client.refresh()?;
    let heads = client.heads();
    let monitors = ipc.monitors()?;
    let plan = plan(config, &heads, &monitors);

    let outcome = if plan.needs_apply() {
        let changes = plan.changes();
        let outcome = apply_changes(client, ipc, &changes)?;
        Some(outcome)
    } else {
        None
    };

    let monitors = ipc.monitors()?;
    let state = build_state(&heads, &monitors, config, effective);
    state.write(state_path)?;
    Ok(Reconcile {
        plan,
        outcome,
        state,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Transform;
    use crate::wlr::ModeInfo;

    fn head(name: &str) -> HeadView {
        HeadView {
            name: name.into(),
            description: String::new(),
            make: "LG Electronics".into(),
            model: "22EA63".into(),
            serial: "0x01010101".into(),
            enabled: true,
            position: (0, 0),
            transform: 1,
            scale: 1.0,
            vrr: false,
            current_mode: Some(ModeInfo {
                width: 1920,
                height: 1080,
                refresh_mhz: 60000,
                preferred: false,
                current: true,
            }),
            modes: vec![
                ModeInfo {
                    width: 1920,
                    height: 1080,
                    refresh_mhz: 60000,
                    preferred: true,
                    current: false,
                },
                ModeInfo {
                    width: 1920,
                    height: 1080,
                    refresh_mhz: 60000,
                    preferred: false,
                    current: true,
                },
                ModeInfo {
                    width: 1280,
                    height: 1024,
                    refresh_mhz: 60020,
                    preferred: false,
                    current: false,
                },
            ],
        }
    }

    fn monitor(name: &str, x: i32, y: i32) -> MonitorInfo {
        serde_json::from_str(&format!(
            r#"{{"id":1,"name":"{name}","width":1920,"height":1080,"refreshRate":60.0,
                 "x":{x},"y":{y},"transform":1,"scale":1.0,"disabled":false,"vrr":false}}"#
        ))
        .unwrap()
    }

    fn rule(text: &str) -> Rule {
        let config = Config::parse(&format!("[[output]]\n{text}\n"), Path::new("/tmp/t.toml"))
            .expect("Testregel muss gueltig sein");
        config.output.into_iter().next().unwrap()
    }

    #[test]
    fn internal_mode_disables_the_externals_and_moves_the_panel_to_the_origin() {
        let config = Config::parse(
            r#"
[arrange]
layout = "internal"

[[output]]
name = "DP-5"
position = [0, 0]

[[output]]
make = "AU Optronics"
model = "0x229E"
position = [4720, 0]
"#,
            std::path::Path::new("/tmp/test.toml"),
        )
        .unwrap();

        let mut panel = head("eDP-1");
        panel.make = "AU Optronics".into();
        panel.model = "0x229E".into();
        panel.serial = String::new();
        let external = head("DP-5");

        let plan = plan(&config, &[external, panel], &[]);
        let dp5 = plan.entries.iter().find(|e| e.head == "DP-5").unwrap();
        assert_eq!(dp5.change.enabled, Some(false));
        let edp = plan.entries.iter().find(|e| e.head == "eDP-1").unwrap();
        assert_eq!(edp.change.enabled, Some(true));
        assert_eq!(edp.change.position, Some((0, 0)));
    }

    #[test]
    fn layout_shifts_to_the_origin_when_part_of_the_dock_is_gone() {
        let config = Config::parse(
            r#"
[[output]]
make = "LG Electronics"
model = "22EA63"
serial = "0x01010101"
position = [0, 0]

[[output]]
make = "AU Optronics"
model = "0x229E"
serial = "Unknown"
position = [4720, 0]
"#,
            std::path::Path::new("/tmp/test.toml"),
        )
        .unwrap();

        let mut panel = head("eDP-1");
        panel.make = "AU Optronics".into();
        panel.model = "0x229E".into();
        panel.serial = "Unknown".into();

        // Nur das Panel: die rechte Kante 4720 wird zur linken.
        assert_eq!(layout_shift(&config, &[panel.clone()]), (4720, 0));
        let plan = plan(&config, &[panel.clone()], &[]);
        let entry = plan.entries.iter().find(|e| e.head == "eDP-1").unwrap();
        assert_eq!(entry.change.position, Some((0, 0)));

        // Mit Dock bleibt das Layout, wie es in der Config steht.
        let external = head("DP-5");
        assert_eq!(layout_shift(&config, &[external, panel]), (0, 0));
    }

    #[test]
    fn missing_fields_produce_no_diff() {
        let change = change_from_rule(&rule("make = \"LG Electronics\"")).unwrap();
        let open = unmet(&change, &head("DP-5"), Some(&monitor("DP-5", 0, 0)));
        assert!(open.is_empty(), "nichts anfassen heisst nichts aendern: {open:?}");
    }

    #[test]
    fn position_and_transform_diffs_are_reported() {
        let change =
            change_from_rule(&rule("make = \"LG Electronics\"\nposition = [10, 20]\ntransform = 0"))
                .unwrap();
        let open = unmet(&change, &head("DP-5"), Some(&monitor("DP-5", 0, 0)));
        assert_eq!(open.len(), 2, "{open:?}");
        assert!(open[0].contains("position 0,0 -> 10,20"), "{open:?}");
        assert!(open[1].contains("transform 90 -> normal"), "{open:?}");
    }

    #[test]
    fn matching_state_produces_no_diff() {
        let change = change_from_rule(&rule(
            "make = \"LG Electronics\"\nposition = [0, 0]\ntransform = 90\nscale = 1\nvrr = false",
        ))
        .unwrap();
        assert!(unmet(&change, &head("DP-5"), Some(&monitor("DP-5", 0, 0))).is_empty());
    }

    #[test]
    fn same_size_and_refresh_is_not_a_diff_even_for_another_mode_object() {
        // DP-5 laeuft real auf einem nicht-preferierten 1920x1080@60.000-Objekt.
        let change =
            change_from_rule(&rule("make = \"LG Electronics\"\nmode = \"preferred\"")).unwrap();
        assert!(unmet(&change, &head("DP-5"), Some(&monitor("DP-5", 0, 0))).is_empty());
    }

    #[test]
    fn mode_change_is_reported_with_both_sides() {
        let change = change_from_rule(&rule("make = \"LG Electronics\"\nmode = \"1280x1024\""))
            .unwrap();
        let open = unmet(&change, &head("DP-5"), Some(&monitor("DP-5", 0, 0)));
        assert_eq!(open.len(), 1, "{open:?}");
        assert!(open[0].contains("1920x1080@60.000Hz -> 1280x1024@60.020Hz"), "{open:?}");
    }

    #[test]
    fn refresh_selects_the_mode_and_is_reported() {
        let change = change_from_rule(&rule(
            "make = \"LG Electronics\"\nmode = \"1280x1024\"\nrefresh = 60.02",
        ))
        .unwrap();
        assert!(matches!(
            change.mode,
            Some(ModeSel::Size {
                refresh_mhz: Some(60020),
                ..
            })
        ));
    }

    #[test]
    fn unresolvable_mode_is_reported_instead_of_panicking() {
        let change =
            change_from_rule(&rule("make = \"LG Electronics\"\nmode = \"3840x2160\"")).unwrap();
        let open = unmet(&change, &head("DP-5"), Some(&monitor("DP-5", 0, 0)));
        assert_eq!(open.len(), 1);
        assert!(open[0].contains("Modus nicht aufloesbar"), "{open:?}");
        assert!(open[0].contains("3840x2160"), "{open:?}");
    }

    #[test]
    fn disabled_head_only_reports_the_enable_flag() {
        let mut m = monitor("DP-5", 0, 0);
        m.disabled = true;
        let change = change_from_rule(&rule(
            "make = \"LG Electronics\"\nenabled = true\nposition = [10, 20]",
        ))
        .unwrap();
        let open = unmet(&change, &head("DP-5"), Some(&m));
        assert_eq!(open, vec!["enabled false -> true".to_string()]);
    }

    #[test]
    fn head_missing_from_ipc_counts_as_disabled() {
        let change = change_from_rule(&rule("make = \"LG Electronics\"\nenabled = true")).unwrap();
        assert_eq!(
            unmet(&change, &head("DP-5"), None),
            vec!["enabled false -> true".to_string()]
        );
    }

    #[test]
    fn plan_picks_the_rule_and_reports_only_real_diffs() {
        let config = Config::parse(
            "[[output]]\nmake = \"LG Electronics\"\nposition = [0, 0]\n\n\
             [[output]]\nmake = \"Microstep\"\nposition = [999, 999]\n",
            Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let heads = vec![head("DP-5"), {
            let mut h = head("HDMI-A-1");
            h.make = "Microstep".into();
            h.model = "MSI MAG321CQR".into();
            h.serial = "KA3H".into();
            h.position = (1080, 0);
            h
        }];
        let monitors = vec![monitor("DP-5", 0, 0), monitor("HDMI-A-1", 1080, 0)];
        let plan = plan(&config, &heads, &monitors);
        assert!(plan.needs_apply());
        let changes = plan.changes();
        assert_eq!(changes.len(), 1, "nur der abweichende Head: {changes:?}");
        assert!(changes.contains_key("HDMI-A-1"));
        assert_eq!(plan.entries[0].rule.as_deref(), Some("make=LG Electronics"));
    }

    #[test]
    fn head_without_rule_is_listed_but_never_changed() {
        let config = Config::parse("[[output]]\nmake = \"Microstep\"\n", Path::new("/tmp/t.toml"))
            .unwrap();
        let heads = vec![head("DP-5")];
        let plan = plan(&config, &heads, &[monitor("DP-5", 0, 0)]);
        assert!(!plan.needs_apply());
        assert_eq!(plan.entries[0].rule, None);
        assert!(plan.changes().is_empty());
    }

    #[test]
    fn bases_prefer_ipc_over_the_protocol_view() {
        let heads = vec![head("DP-5")];
        let from_ipc = bases(&heads, &[monitor("DP-5", 5, 7)]);
        assert_eq!(from_ipc["DP-5"].position, (5, 7));
        // Ohne IPC-Eintrag gilt der Protokollstand.
        let from_protocol = bases(&heads, &[]);
        assert_eq!(from_protocol["DP-5"].position, (0, 0));
    }

    #[test]
    fn transform_names_cover_the_whole_enum() {
        assert_eq!(transform_name(0), "normal");
        assert_eq!(transform_name(1), "90");
        assert_eq!(transform_name(3), "270");
        assert_eq!(transform_name(5), "flipped-90");
        assert_eq!(transform_name(9), "unbekannt");
    }

    #[test]
    fn change_from_rule_maps_every_property() {
        let change = change_from_rule(&rule(
            "make = \"X\"\nenabled = false\nmode = \"preferred\"\nposition = [1, 2]\n\
             scale = 1.25\ntransform = \"flipped-90\"\nvrr = true",
        ))
        .unwrap();
        assert_eq!(change.enabled, Some(false));
        assert_eq!(change.mode, Some(ModeSel::Preferred));
        assert_eq!(change.position, Some((1, 2)));
        assert_eq!(change.scale, Some(1.25));
        assert_eq!(change.transform, Some(5));
        assert_eq!(change.vrr, Some(true));
    }

    #[test]
    fn state_is_built_from_ipc_and_the_matching_rule() {
        let config = Config::parse(
            "[[output]]\nmake = \"LG Electronics\"\nmodel = \"22EA63\"\n",
            Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let state = build_state(&[head("DP-5")], &[monitor("DP-5", 3, 4)], &config, Some(true));
        assert_eq!(state.effective, Some(true));
        assert_eq!(state.outputs.len(), 1);
        let out = &state.outputs[0];
        assert_eq!(out.position, [3, 4]);
        assert_eq!(out.mode.as_deref(), Some("1920x1080"));
        assert_eq!(out.transform, "90");
        assert_eq!(out.rule.as_deref(), Some("make=LG Electronics model=22EA63"));
    }

    #[test]
    fn transform_degrees_and_names_agree_in_the_rule() {
        let by_degree = change_from_rule(&rule("make = \"X\"\ntransform = 270")).unwrap();
        let by_name = change_from_rule(&rule("make = \"X\"\ntransform = \"270\"")).unwrap();
        assert_eq!(by_degree.transform, Some(3));
        assert_eq!(by_name.transform, Some(3));
        assert_eq!(Transform::Degrees(270), Transform::Degrees(270));
    }
}
