//! Regeln → gewuenschter Zustand, Vergleich mit dem Ist-Zustand, Anwenden und Pruefen.
//!
//! Ist-Zustand kommt aus Hyprland-IPC (`j/monitors`), nicht aus den Protokoll-Events:
//! Hyprland kuendigt eine angewandte Aenderung nicht zuverlaessig per Head-Event an
//! (M0: nach dem Apply trugen die Events die alten Werte).

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use crate::config::{Config, HeadId, ModeSpec, Rule, Transform, parse_mode};
use crate::hypr::{Ipc, MonitorInfo};
use crate::state::{OutputState, StateFile, Undo, now_secs};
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
    /// B2: Grund, warum der Plan nicht angewendet werden darf. `None` heisst anwendbar.
    pub blocked: Option<String>,
}

impl Plan {
    pub fn needs_apply(&self) -> bool {
        self.blocked.is_none() && self.entries.iter().any(|e| !e.unmet.is_empty())
    }

    /// Nur die Heads, an denen sich etwas aendern soll. Ein gesperrter Plan aendert nichts.
    pub fn changes(&self) -> HashMap<String, HeadChange> {
        if self.blocked.is_some() {
            return HashMap::new();
        }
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

/// Bleibt der Ausgang nach dem Plan aktiv? Ohne `enabled` in der Aenderung gilt der Ist-Zustand.
fn stays_active(entry: &PlanEntry, monitors: &[MonitorInfo]) -> bool {
    match entry.change.enabled {
        Some(want) => want,
        None => monitors
            .iter()
            .find(|m| m.name == entry.head)
            .map(|m| !m.disabled)
            .unwrap_or(false),
    }
}

pub fn plan(config: &Config, heads: &[HeadView], monitors: &[MonitorInfo]) -> Plan {
    let mut entries = Vec::new();
    let internal_only = config.arrange.internal();
    let (shift_x, shift_y) = layout_shift(config, heads);
    // B1: das interne Panel ist das einzige angeschlossene Anzeigegeraet mit Regel.
    let ruled: Vec<&HeadView> = heads
        .iter()
        .filter(|h| config.rule_for(&h.head_id()).is_some())
        .collect();
    let panel_alone = ruled.len() == 1 && is_internal(&ruled[0].name);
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
                if panel_alone && rule.enabled == Some(false) {
                    // B1: `enabled = false` wird ignoriert — sonst bleibt nichts uebrig.
                    change.enabled = Some(true);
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

    // B2: ein Plan, der keinen Ausgang aktiv laesst, wird nicht angewendet.
    let blocked = if entries.iter().any(|e| stays_active(e, monitors)) {
        None
    } else {
        let names: Vec<&str> = entries.iter().map(|e| e.head.as_str()).collect();
        Some(format!(
            "nie alles aus: der Plan wuerde keinen Ausgang aktiv lassen ({})",
            names.join(", ")
        ))
    };
    if let Some(reason) = &blocked {
        for entry in &mut entries {
            entry.unmet.push(reason.clone());
        }
    }
    Plan { entries, blocked }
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

/// B3: Welche Ausgaenge nach diesem Lauf als **guter Zustand** gelten.
///
/// Verifiziert heisst: die Aenderung kam an (oder es war nichts anzuwenden) und Hyprland hat
/// die Konfiguration bestaetigt. Ein ausgeschalteter Ausgang ist nur dann ein guter Zustand,
/// wenn er bewusst aus sein soll (`deliberate_off`) — sonst ist „aus" kein Zustand, den der
/// Dienst wiederherstellen soll.
pub fn good_by<'a>(
    outcome: Option<&'a Outcome>,
    deliberate_off: &'a dyn Fn(&str) -> bool,
) -> impl Fn(&str, bool) -> bool + 'a {
    move |name, enabled_now| {
        let verified = match outcome {
            None => true,
            Some(o) => {
                o.status == Status::Succeeded && !o.unmet.iter().any(|(head, _)| head == name)
            }
        };
        verified && (enabled_now || deliberate_off(name))
    }
}

/// B3: Ein Ausgang, dessen neuer Eintrag kein guter Zustand ist, behaelt seinen letzten
/// verifizierten Eintrag — sonst verlöre der Dienst den Zustand, den er wiederherstellen soll,
/// sobald ein fremder Akteur ihn ausschaltet.
pub fn keep_good(previous: Option<&StateFile>, state: &mut StateFile) {
    let Some(previous) = previous else {
        return;
    };
    for old in &previous.outputs {
        if !old.enabled || old.verified_at.is_none() {
            continue;
        }
        let Some(slot) = state.outputs.iter_mut().find(|o| o.name == old.name) else {
            continue;
        };
        if slot.verified_at.is_none() {
            *slot = old.clone();
        }
    }
}

pub fn build_state<F>(
    heads: &[HeadView],
    monitors: &[MonitorInfo],
    config: &Config,
    effective: Option<bool>,
    good: F,
) -> StateFile
where
    F: Fn(&str, bool) -> bool,
{
    let now = now_secs();
    let outputs = heads
        .iter()
        .map(|head| {
            let current = monitors.iter().find(|m| m.name == head.name);
            let enabled_now = current.map(|m| !m.disabled).unwrap_or(head.enabled);
            OutputState {
                name: head.name.clone(),
                make: head.make.clone(),
                model: head.model.clone(),
                serial: head.serial.clone(),
                enabled: enabled_now,
                mode: current.map(|m| format!("{}x{}", m.width, m.height)),
                refresh: current.map(|m| m.refresh_rate),
                position: current
                    .map(|m| [m.x, m.y])
                    .unwrap_or([head.position.0, head.position.1]),
                scale: current.map(|m| m.scale).unwrap_or(head.scale),
                transform: transform_name(current.map(|m| m.transform).unwrap_or(head.transform)),
                vrr: current.map(|m| m.vrr).unwrap_or(head.vrr),
                rule: config.rule_for(&head.head_id()).map(|r| r.identity()),
                verified_at: good(&head.name, enabled_now).then_some(now),
            }
        })
        .collect();
    StateFile::new(effective, outputs)
}

/// Hyprlands eigener Not-Ausgang: er entsteht, sobald alle echten Ausgaenge ausgeschaltet
/// sind, und laesst sich nicht ausschalten (gemessen 2026-12-05, Hyprland 0.57.2).
pub fn is_fallback(name: &str) -> bool {
    name == "FALLBACK"
}

/// B3: Sind alle Ausgaenge aus, die der letzte gute Zustand aktiv hatte?
///
/// Geprueft wird `disabled` — die Hyprland-Eigenschaft. Ein Ausgang, der **dunkel und trotzdem
/// aktiv** ist (Deckel zu, DPMS aus am internen Panel), kann die Bedingung nie erfuellen und
/// darf sie nicht blockieren: er ist ohnehin nicht wiederherstellbar, weil es nichts anzuzeigen
/// gibt. Ein bereits ausgeschalteter Ausgang bleibt in der Menge — sonst waere „alles aus" nie
/// feststellbar, falls Hyprland `dpmsStatus` fuer ausgeschaltete Ausgaenge als `false` meldet.
///
/// Hyprland haelt bei „alles aus" von sich aus einen `FALLBACK`-Ausgang aktiv; er steht nicht
/// fuer ein Anzeigegeraet, das der Dienst wiederherstellen muesste, und wuerde die Bedingung
/// sonst nie erfuellen lassen. Kein angeschlossener Ausgang heisst ebenfalls kein Restore.
pub fn all_outputs_off(state: &StateFile, connected: &[MonitorInfo]) -> bool {
    let relevant: Vec<&MonitorInfo> = connected
        .iter()
        .filter(|m| !is_fallback(&m.name))
        .filter(|m| m.dpms || m.disabled)
        .filter(|m| {
            state
                .outputs
                .iter()
                .any(|o| o.name == m.name && o.enabled && o.verified_at.is_some())
        })
        .collect();
    !relevant.is_empty() && relevant.iter().all(|m| m.disabled)
}

/// Ein aufgezeichneter Ausgang als Aenderung: wieder an, mit den zuletzt verifizierten Werten.
fn snapshot_change(out: &OutputState) -> Result<HeadChange, String> {
    let mode = match &out.mode {
        None => None,
        Some(text) => Some(match parse_mode(text)? {
            ModeSpec::Preferred => ModeSel::Preferred,
            ModeSpec::Size { width, height } => ModeSel::Size {
                width,
                height,
                refresh_mhz: out.refresh.map(|hz| (hz * 1000.0).round() as i32),
            },
        }),
    };
    Ok(HeadChange {
        enabled: Some(true),
        mode,
        position: Some((out.position[0], out.position[1])),
        scale: Some(out.scale),
        // "unbekannt" entsteht nur bei einem Transform-Wert > 7, den Hyprland nicht meldet;
        // dann bleibt der Ausgang unangetastet.
        transform: Some(Transform::Name(out.transform.clone()).to_wlr()?),
        vrr: Some(out.vrr),
    })
}

/// B3: Kam nach einem Restore ueberhaupt wieder ein Ausgang zurueck?
///
/// Hyprland rundet `scale` und meldet `vrr` je nach Lage anders, als es aufgezeichnet wurde —
/// eine Abweichung heisst nicht, dass der Restore nichts bewirkt hat. Gemessen wird deshalb,
/// ob wieder ein echter Ausgang an ist (Hyprlands `FALLBACK` zaehlt nicht).
pub fn restore_had_effect(after: &[MonitorInfo]) -> bool {
    after
        .iter()
        .any(|m| !m.disabled && !is_fallback(&m.name))
}

/// B3: Aenderungen, die den letzten guten Zustand wiederherstellen.
///
/// `None`, wenn es nichts wiederherzustellen gibt: kein verifizierter aktiver Ausgang
/// unter den verbundenen — dann kaempft der Dienst nicht gegen die eigene Config.
pub fn restore_changes(
    state: &StateFile,
    connected: &[MonitorInfo],
) -> Option<HashMap<String, HeadChange>> {
    let mut changes = HashMap::new();
    for out in &state.outputs {
        if !out.enabled || out.verified_at.is_none() || is_fallback(&out.name) {
            continue;
        }
        if !connected.iter().any(|m| m.name == out.name) {
            continue;
        }
        if let Ok(change) = snapshot_change(out) {
            changes.insert(out.name.clone(), change);
        }
    }
    (!changes.is_empty()).then_some(changes)
}

/// A3: Schnappschuss der betroffenen Ausgaenge **vor** dem Anwenden — und gleich in die
/// Zustandsdatei, damit `shm undo` ihn auch nach einem Abbruch noch findet.
pub fn snapshot_before(
    heads: &[HeadView],
    monitors: &[MonitorInfo],
    config: &Config,
    effective: Option<bool>,
    changes: &HashMap<String, HeadChange>,
    state_path: &Path,
) -> Result<Undo, String> {
    let mut pre = build_state(heads, monitors, config, effective, |_, _| false);
    let outputs = pre
        .outputs
        .iter()
        .filter(|o| changes.contains_key(&o.name))
        .cloned()
        .collect();
    let undo = Undo {
        unix_seconds: now_secs(),
        outputs,
    };
    pre.undo = Some(undo.clone());
    pre.write(state_path)?;
    Ok(undo)
}

pub struct UndoReport {
    /// Was zurueckgenommen wurde, je Ausgang eine Zeile.
    pub restored: Vec<String>,
    /// Abweichungen nach dem Zuruecknehmen; leer heisst verifiziert.
    pub unmet: Vec<(String, Vec<String>)>,
}

fn describe_snapshot(out: &OutputState) -> String {
    format!(
        "{}: enabled={} mode={} refresh={} position={},{} scale={} transform={} vrr={}",
        out.name,
        out.enabled,
        out.mode.as_deref().unwrap_or("-"),
        out.refresh.map(|hz| format!("{hz:.3}")).unwrap_or_else(|| "-".into()),
        out.position[0],
        out.position[1],
        out.scale,
        out.transform,
        out.vrr
    )
}

/// A3: Was zurueckgenommen wuerde — ohne etwas anzufassen. Ausgaenge, die nicht mehr
/// angeschlossen sind, werden uebersprungen.
pub fn undo_plan(
    snapshot: &Undo,
    heads: &[HeadView],
) -> (HashMap<String, HeadChange>, Vec<String>) {
    let mut changes = HashMap::new();
    let mut restored = Vec::new();
    for out in &snapshot.outputs {
        if !heads.iter().any(|h| h.name == out.name) {
            continue;
        }
        let Ok(change) = snapshot_change(out) else {
            continue;
        };
        restored.push(describe_snapshot(out));
        changes.insert(out.name.clone(), change);
    }
    (changes, restored)
}

/// A3: den letzten Schnappschuss zuruecknehmen. `Ok(None)`: es gibt keinen.
///
/// Der Schnappschuss ist danach verbraucht — auch, wenn das Zuruecknehmen nicht ankam.
pub fn undo(
    client: &mut Client,
    ipc: &Ipc,
    config: &Config,
    state_path: &Path,
    effective: Option<bool>,
) -> Result<Option<UndoReport>, String> {
    let mut state = StateFile::read(state_path)?;
    let Some(snapshot) = state.undo.take() else {
        return Ok(None);
    };
    client.refresh()?;
    let heads = client.heads();
    let (changes, restored) = undo_plan(&snapshot, &heads);

    let outcome = if changes.is_empty() {
        None
    } else {
        Some(apply_changes(client, ipc, &changes)?)
    };
    let unmet = outcome
        .as_ref()
        .map(|o| o.unmet.clone())
        .unwrap_or_default();

    let monitors = ipc.monitors()?;
    let mut after = build_state(
        &heads,
        &monitors,
        config,
        effective,
        good_by(outcome.as_ref(), &|_| false),
    );
    keep_good(Some(&state), &mut after);
    after.undo = None;
    after.write(state_path)?;

    Ok(Some(UndoReport { restored, unmet }))
}

/// A4: ein verglichenes Identitaetsfeld.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub field: String,
    pub rule: String,
    pub head: String,
}

/// A4: eine Regel, die nicht passte — samt den Feldern, die nicht uebereinstimmten.
#[derive(Debug, Clone, PartialEq)]
pub struct Rejected {
    /// Nummer der Regel in der Config, ab 1.
    pub number: usize,
    pub identity: String,
    pub mismatches: Vec<Field>,
}

/// A4: Warum ein Ausgang so behandelt wird.
#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub head: String,
    pub internal: bool,
    /// Nummer (ab 1) und Identitaet der gewinnenden Regel — die erste passende gewinnt.
    pub rule: Option<(usize, String)>,
    /// Identitaetsfelder, die die gewinnende Regel verglichen hat.
    pub compared: Vec<Field>,
    /// Regeln, die nicht passten.
    pub rejected: Vec<Rejected>,
    /// Was die Deckel-Policy mit diesem Ausgang macht.
    pub lid: String,
}

fn identity_fields(rule: &Rule, id: &HeadId) -> Vec<Field> {
    let mut out = Vec::new();
    for (key, value, have) in [
        ("name", &rule.name, &id.name),
        ("make", &rule.make, &id.make),
        ("model", &rule.model, &id.model),
        ("serial", &rule.serial, &id.serial),
    ] {
        if let Some(want) = value {
            out.push(Field {
                field: key.to_string(),
                rule: want.clone(),
                head: have.clone(),
            });
        }
    }
    out
}

/// Was die Deckel-Policy mit diesem Ausgang macht.
pub fn lid_effect(config: &Config, internal: bool, external_active: bool) -> String {
    if !internal {
        return "Deckel zu: keine Aktion an diesem Ausgang — nur das interne Panel wird per \
                DPMS geschaltet"
            .to_string();
    }
    let policy = config.lid.policy().unwrap_or(lid::LidPolicy::Suspend);
    let action = lid::evaluate(policy, config.lid.only_without_external(), external_active);
    let what = match action {
        lid::Action::Nothing => "nichts",
        lid::Action::PanelOff => "internes Panel per DPMS aus",
        lid::Action::Suspend => "Suspend",
        lid::Action::LockAndSuspend => "Bildschirm sperren, dann Suspend",
    };
    format!("Deckel zu: {what}")
}

pub fn explain(config: &Config, head: &HeadView, external_active: bool) -> Explanation {
    let id = head.head_id();
    let mut rule = None;
    let mut compared = Vec::new();
    let mut rejected = Vec::new();
    for (index, candidate) in config.output.iter().enumerate() {
        let fields = identity_fields(candidate, &id);
        if candidate.matches(&id) {
            rule = Some((index + 1, candidate.identity()));
            compared = fields;
            break;
        }
        let mismatches = fields
            .into_iter()
            .filter(|f| f.rule != f.head)
            .collect();
        rejected.push(Rejected {
            number: index + 1,
            identity: candidate.identity(),
            mismatches,
        });
    }
    Explanation {
        head: head.name.clone(),
        internal: is_internal(&head.name),
        rule,
        compared,
        rejected,
        lid: lid_effect(config, is_internal(&head.name), external_active),
    }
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

    // Der letzte Schnappschuss bleibt stehen, solange nichts angewendet wird.
    let previous_state = StateFile::read(state_path).ok();
    let previous_undo = previous_state.as_ref().and_then(|s| s.undo.clone());
    let snapshot = if plan.needs_apply() {
        let changes = plan.changes();
        Some(snapshot_before(
            &heads, &monitors, config, effective, &changes, state_path,
        )?)
    } else {
        previous_undo
    };

    let outcome = if plan.needs_apply() {
        let changes = plan.changes();
        let outcome = apply_changes(client, ipc, &changes)?;
        Some(outcome)
    } else {
        None
    };

    let monitors = ipc.monitors()?;
    let deliberate_off = |name: &str| {
        heads
            .iter()
            .find(|h| h.name == name)
            .and_then(|h| config.rule_for(&h.head_id()))
            .map(|rule| rule.enabled == Some(false))
            .unwrap_or(false)
    };
    let mut state = build_state(
        &heads,
        &monitors,
        config,
        effective,
        good_by(outcome.as_ref(), &deliberate_off),
    );
    keep_good(previous_state.as_ref(), &mut state);
    state.undo = snapshot;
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
        let state = build_state(
            &[head("DP-5")],
            &[monitor("DP-5", 3, 4)],
            &config,
            Some(true),
            |_, _| true,
        );
        assert_eq!(state.effective, Some(true));
        assert_eq!(state.outputs.len(), 1);
        let out = &state.outputs[0];
        assert_eq!(out.position, [3, 4]);
        assert_eq!(out.mode.as_deref(), Some("1920x1080"));
        assert_eq!(out.transform, "90");
        assert_eq!(out.rule.as_deref(), Some("make=LG Electronics model=22EA63"));
        assert!(out.verified_at.is_some(), "verifizierter Zustand wird gestempelt");
    }

    #[test]
    fn only_verified_outputs_get_a_stamp() {
        let config = Config::parse("[[output]]\nmake = \"LG Electronics\"\n", Path::new("/tmp/t.toml"))
            .unwrap();
        let state = build_state(
            &[head("DP-5")],
            &[monitor("DP-5", 0, 0)],
            &config,
            None,
            |name, _| name == "DP-5",
        );
        assert!(state.outputs[0].verified_at.is_some());
        let unverified = build_state(
            &[head("DP-5")],
            &[monitor("DP-5", 0, 0)],
            &config,
            None,
            |_, _| false,
        );
        assert_eq!(unverified.outputs[0].verified_at, None);
    }

    #[test]
    fn good_by_follows_the_outcome_and_the_deliberate_off() {
        let outcome = Outcome {
            status: Status::Succeeded,
            requested: vec![],
            unmet: vec![("DP-5".to_string(), vec!["position 0,0 -> 10,0".to_string()])],
        };
        let good = good_by(Some(&outcome), &|_| false);
        assert!(!good("DP-5", true), "Abweichung heisst kein guter Zustand");
        assert!(good("HDMI-A-1", true));

        // Hyprland hat die Konfiguration nicht bestaetigt: nichts gilt als gut.
        let refused = Outcome {
            status: Status::Cancelled,
            requested: vec![],
            unmet: vec![],
        };
        assert!(!good_by(Some(&refused), &|_| false)("DP-5", true));

        // Ohne Anwenden stimmt der Ist-Zustand mit den Regeln ueberein.
        assert!(good_by(None, &|_| false)("DP-5", true));

        // Aus ist nur dann ein guter Zustand, wenn es bewusst so soll.
        assert!(!good_by(None, &|_| false)("DP-5", false));
        assert!(good_by(None, &|name: &str| name == "DP-5")("DP-5", false));
    }

    /// B3: der letzte gute Eintrag ueberlebt es, wenn ein Ausgang von aussen ausgeschaltet wird.
    #[test]
    fn keep_good_survives_an_external_switch_off() {
        let good = StateFile {
            version: 2,
            unix_seconds: 1,
            effective: Some(true),
            outputs: vec![recorded("DP-5", true, true)],
            undo: None,
        };
        let mut now = StateFile {
            version: 2,
            unix_seconds: 2,
            effective: Some(true),
            outputs: vec![recorded("DP-5", false, false)],
            undo: None,
        };
        keep_good(Some(&good), &mut now);
        assert!(now.outputs[0].enabled, "der gute Eintrag bleibt stehen");
        assert!(now.outputs[0].verified_at.is_some());

        // Ein Eintrag, der selbst gut ist, wird nicht ueberschrieben.
        let mut fresh = StateFile {
            version: 2,
            unix_seconds: 3,
            effective: Some(true),
            outputs: vec![recorded("DP-5", false, true)],
            undo: None,
        };
        keep_good(Some(&good), &mut fresh);
        assert!(!fresh.outputs[0].enabled, "bewusst aus bleibt aus");
    }

    #[test]
    fn transform_degrees_and_names_agree_in_the_rule() {
        let by_degree = change_from_rule(&rule("make = \"X\"\ntransform = 270")).unwrap();
        let by_name = change_from_rule(&rule("make = \"X\"\ntransform = \"270\"")).unwrap();
        assert_eq!(by_degree.transform, Some(3));
        assert_eq!(by_name.transform, Some(3));
        assert_eq!(Transform::Degrees(270), Transform::Degrees(270));
    }

    /// B1: das Panel ist das einzige Anzeigegeraet mit Regel — `enabled = false` wird ignoriert.
    #[test]
    fn b1_keeps_the_panel_on_when_it_is_the_only_ruled_output() {
        let config = Config::parse(
            "[[output]]\nname = \"eDP-1\"\nenabled = false\n",
            Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let mut panel = head("eDP-1");
        panel.make = String::new();
        panel.model = String::new();
        panel.serial = String::new();
        // Ein externer Ausgang ohne Regel aendert nichts an B1.
        let plan = plan(&config, &[panel.clone(), head("DP-5")], &[monitor("eDP-1", 0, 0)]);
        let entry = plan.entries.iter().find(|e| e.head == "eDP-1").unwrap();
        assert_eq!(entry.change.enabled, Some(true), "Panel muss an bleiben");
        assert_eq!(plan.blocked, None);
    }

    /// B1 greift nicht, sobald ein zweites Anzeigegeraet eine Regel hat.
    #[test]
    fn b1_does_not_fire_with_a_second_ruled_output() {
        let config = Config::parse(
            "[[output]]\nname = \"eDP-1\"\nenabled = false\n\n\
             [[output]]\nname = \"DP-5\"\nposition = [0, 0]\n",
            Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let mut panel = head("eDP-1");
        panel.make = String::new();
        panel.model = String::new();
        panel.serial = String::new();
        let plan = plan(
            &config,
            &[panel, head("DP-5")],
            &[monitor("eDP-1", 0, 0), monitor("DP-5", 0, 0)],
        );
        let entry = plan.entries.iter().find(|e| e.head == "eDP-1").unwrap();
        assert_eq!(entry.change.enabled, Some(false));
        assert_eq!(plan.blocked, None, "DP-5 bleibt aktiv");
    }

    /// B2: ein Plan, der alles ausschalten wuerde, wird nicht angewendet.
    #[test]
    fn b2_blocks_a_plan_that_leaves_no_output_active() {
        let config = Config::parse(
            "[[output]]\nname = \"eDP-1\"\nenabled = false\n\n\
             [[output]]\nname = \"DP-5\"\nenabled = false\n",
            Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let mut panel = head("eDP-1");
        panel.make = String::new();
        panel.model = String::new();
        panel.serial = String::new();
        let plan = plan(
            &config,
            &[panel, head("DP-5")],
            &[monitor("eDP-1", 0, 0), monitor("DP-5", 0, 0)],
        );
        assert!(plan.blocked.is_some(), "Plan muss gesperrt sein: {plan:?}");
        assert!(!plan.needs_apply(), "gesperrter Plan wird nicht angewendet");
        assert!(plan.changes().is_empty(), "gesperrter Plan aendert nichts");
        assert!(
            plan.entries.iter().all(|e| e
                .unmet
                .iter()
                .any(|u| u.contains("nie alles aus"))),
            "der Grund steht als offene Anforderung in jedem Eintrag: {plan:?}"
        );
    }

    /// B2: ein Ausgang ohne Regel bleibt, wie er ist — ist er an, ist der Plan nicht gesperrt.
    #[test]
    fn b2_does_not_block_while_a_ruleless_output_stays_active() {
        let config = Config::parse(
            "[[output]]\nname = \"DP-5\"\nenabled = false\n",
            Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let plan = plan(
            &config,
            &[head("DP-5"), head("HDMI-A-1")],
            &[monitor("DP-5", 0, 0), monitor("HDMI-A-1", 0, 0)],
        );
        assert_eq!(plan.blocked, None);
        assert!(plan.needs_apply());
    }

    fn off(name: &str) -> MonitorInfo {
        let mut m = monitor(name, 0, 0);
        m.disabled = true;
        m
    }

    /// Aktiv, aber per DPMS dunkel — der Deckel ist zu.
    fn dark(name: &str) -> MonitorInfo {
        let mut m = monitor(name, 0, 0);
        m.dpms = false;
        m
    }

    fn state_with(outputs: Vec<OutputState>) -> StateFile {
        StateFile {
            version: 2,
            unix_seconds: 0,
            effective: Some(true),
            outputs,
            undo: None,
        }
    }

    /// B3: „alles aus" heisst `disabled`; ein dunkles Panel (Deckel zu) blockiert den Restore
    /// nicht — es gibt dort nichts anzuzeigen.
    #[test]
    fn all_outputs_off_ignores_a_dark_panel_and_needs_a_connected_output() {
        let state = state_with(vec![recorded("DP-5", true, true), recorded("eDP-1", true, true)]);
        assert!(!all_outputs_off(&state, &[]), "kein Ausgang verbunden");
        assert!(all_outputs_off(&state, &[off("DP-5"), off("eDP-1")]), "alle relevanten disabled");
        assert!(
            !all_outputs_off(&state, &[off("DP-5"), monitor("eDP-1", 0, 0)]),
            "eDP-1 ist noch an"
        );
        // Deckel zu, ein fremder Akteur schaltet DP-5 aus: genau dieser Fall muss den Restore
        // ausloesen — das dunkle Panel darf ihn nicht verhindern.
        assert!(
            all_outputs_off(&state, &[off("DP-5"), dark("eDP-1")]),
            "ein dunkles Panel darf den Restore nicht blockieren"
        );
    }

    /// B3: Ist nur noch ein dunkler Ausgang uebrig, gibt es nichts wiederherzustellen.
    #[test]
    fn all_outputs_off_needs_more_than_a_dark_output() {
        let state = state_with(vec![recorded("eDP-1", true, true)]);
        assert!(
            !all_outputs_off(&state, &[dark("eDP-1")]),
            "nur dunkel heisst kein Restore"
        );
    }

    /// B3: Ein ausgeschalteter Ausgang bleibt in der Menge, auch wenn Hyprland ihn als dunkel
    /// meldet — sonst waere „alles aus" nie feststellbar.
    #[test]
    fn all_outputs_off_counts_a_disabled_output_even_when_reported_dark() {
        let state = state_with(vec![recorded("DP-5", true, true)]);
        let mut dark_off = off("DP-5");
        dark_off.dpms = false;
        assert!(all_outputs_off(&state, &[dark_off]));
    }

    /// B3: „wirkungslos" heisst: nach dem Restore ist kein echter Ausgang an.
    #[test]
    fn restore_had_effect_ignores_hyprlands_fallback() {
        assert!(restore_had_effect(&[monitor("DP-5", 0, 0)]));
        assert!(!restore_had_effect(&[off("DP-5")]));
        assert!(
            !restore_had_effect(&[off("DP-5"), monitor("FALLBACK", 0, 0)]),
            "Hyprlands FALLBACK ist kein Erfolg des Restores"
        );
        assert!(!restore_had_effect(&[]));
    }

    /// B3: Hyprlands FALLBACK-Ausgang darf die Bedingung nicht verhindern.
    #[test]
    fn all_outputs_off_ignores_hyprlands_fallback_output() {
        let state = state_with(vec![recorded("DP-5", true, true)]);
        // Alles echte aus, Hyprland haelt FALLBACK aktiv.
        assert!(all_outputs_off(&state, &[off("DP-5"), monitor("FALLBACK", 0, 0)]));
        // Ohne aufgezeichneten aktiven Ausgang gibt es nichts wiederherzustellen.
        let empty = state_with(vec![recorded("DP-5", false, true)]);
        assert!(!all_outputs_off(&empty, &[off("DP-5"), monitor("FALLBACK", 0, 0)]));
        // Ein Ausgang, den der gute Zustand nicht kannte, zaehlt nicht mit.
        let unknown = state_with(vec![]);
        assert!(!all_outputs_off(&unknown, &[off("DP-5")]));
    }

    fn recorded(name: &str, enabled: bool, verified: bool) -> OutputState {
        OutputState {
            name: name.into(),
            make: "LG Electronics".into(),
            model: "22EA63".into(),
            serial: "0x01010101".into(),
            enabled,
            mode: Some("1920x1080".into()),
            refresh: Some(60.0),
            position: [100, 0],
            scale: 1.25,
            transform: "90".into(),
            vrr: true,
            rule: None,
            verified_at: verified.then_some(1_700_000_000),
        }
    }

    /// B3: wiederhergestellt wird nur ein verifizierter, aktiver, angeschlossener Ausgang.
    #[test]
    fn restore_needs_a_verified_active_connected_output() {
        let state = state_with;
        let connected = vec![off("DP-5")];

        assert!(restore_changes(&state(vec![recorded("DP-5", true, true)]), &connected).is_some());
        assert!(
            restore_changes(&state(vec![recorded("DP-5", true, false)]), &connected).is_none(),
            "nicht verifiziert heisst kein guter Zustand"
        );
        assert!(
            restore_changes(&state(vec![recorded("DP-5", false, true)]), &connected).is_none(),
            "Aufzeichnung ohne aktiven Ausgang"
        );
        assert!(
            restore_changes(&state(vec![recorded("HDMI-A-1", true, true)]), &connected).is_none(),
            "nicht angeschlossen"
        );
        assert!(restore_changes(&state(vec![]), &connected).is_none());
        assert!(
            restore_changes(&state(vec![recorded("FALLBACK", true, true)]), &connected).is_none(),
            "Hyprlands FALLBACK ist kein Wiederherstellungsziel"
        );
    }

    /// B3: der Restore nimmt die zuletzt verifizierten Werte.
    #[test]
    fn restore_rebuilds_the_recorded_values() {
        let state = state_with(vec![recorded("DP-5", true, true)]);
        let changes = restore_changes(&state, &[off("DP-5")]).unwrap();
        let change = &changes["DP-5"];
        assert_eq!(change.enabled, Some(true));
        assert_eq!(change.position, Some((100, 0)));
        assert_eq!(change.scale, Some(1.25));
        assert_eq!(change.transform, Some(1), "transform \"90\" -> wlr 1");
        assert_eq!(change.vrr, Some(true));
        assert_eq!(
            change.mode,
            Some(ModeSel::Size {
                width: 1920,
                height: 1080,
                refresh_mhz: Some(60000)
            })
        );
    }

    /// A3: der Schnappschuss enthaelt nur die Ausgaenge, die angefasst werden.
    #[test]
    fn snapshot_holds_only_the_affected_outputs() {
        let dir = std::env::temp_dir().join(format!("shm-snap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.json");
        let config = Config::parse("[[output]]\nname = \"DP-5\"\n", Path::new("/tmp/t.toml"))
            .unwrap();
        let mut changes = HashMap::new();
        changes.insert("DP-5".to_string(), HeadChange::default());

        let undo = snapshot_before(
            &[head("DP-5"), head("HDMI-A-1")],
            &[monitor("DP-5", 7, 8), monitor("HDMI-A-1", 0, 0)],
            &config,
            Some(true),
            &changes,
            &path,
        )
        .unwrap();

        assert_eq!(undo.outputs.len(), 1);
        assert_eq!(undo.outputs[0].name, "DP-5");
        assert_eq!(undo.outputs[0].position, [7, 8]);
        // Er liegt schon in der Datei, bevor angewendet wird.
        let written = StateFile::read(&path).unwrap();
        assert_eq!(written.undo.as_ref().unwrap().outputs, undo.outputs);
        assert_eq!(written.outputs[0].verified_at, None, "vor dem Anwenden");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A3: `undo` nimmt die aufgezeichneten Werte und ueberspringt Ausgaenge, die weg sind.
    #[test]
    fn undo_plan_restores_recorded_values_and_skips_missing_heads() {
        let snapshot = Undo {
            unix_seconds: 1,
            outputs: vec![recorded("DP-5", true, true), recorded("HDMI-A-1", true, true)],
        };
        let (changes, restored) = undo_plan(&snapshot, &[head("DP-5")]);
        assert_eq!(changes.len(), 1);
        assert!(changes.contains_key("DP-5"));
        assert_eq!(restored.len(), 1);
        assert!(restored[0].starts_with("DP-5: enabled=true"), "{restored:?}");
    }

    /// A4: die erste passende Regel gewinnt; genannt werden die verglichenen Felder.
    #[test]
    fn explain_names_the_winning_rule_and_the_compared_fields() {
        let config = Config::parse(
            "[[output]]\nmake = \"Microstep\"\n\n\
             [[output]]\nmake = \"LG Electronics\"\nmodel = \"22EA63\"\nposition = [0, 0]\n",
            Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let explanation = explain(&config, &head("DP-5"), true);
        let (number, identity) = explanation.rule.clone().expect("Regel 2 muss gewinnen");
        assert_eq!(number, 2, "die erste passende Regel gewinnt");
        assert_eq!(identity, "make=LG Electronics model=22EA63");
        assert_eq!(
            explanation.compared,
            vec![
                Field {
                    field: "make".into(),
                    rule: "LG Electronics".into(),
                    head: "LG Electronics".into(),
                },
                Field {
                    field: "model".into(),
                    rule: "22EA63".into(),
                    head: "22EA63".into(),
                },
            ]
        );
        assert_eq!(explanation.rejected.len(), 1, "Regel 1 passte nicht");
        assert!(!explanation.internal);
        assert!(explanation.lid.contains("keine Aktion"));
    }

    /// A4: passt keine Regel, nennt `explain` die Felder, die nicht uebereinstimmten.
    #[test]
    fn explain_reports_the_mismatching_fields() {
        let config = Config::parse(
            "[[output]]\nmake = \"LG Electronics\"\nmodel = \"22EA62\"\n",
            Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let mut panel = head("eDP-1");
        panel.model = "22EA63".into();
        let explanation = explain(&config, &panel, false);
        assert_eq!(explanation.rule, None);
        assert_eq!(explanation.rejected.len(), 1);
        let rejected = &explanation.rejected[0];
        assert_eq!(rejected.number, 1);
        assert_eq!(
            rejected.mismatches,
            vec![Field {
                field: "model".into(),
                rule: "22EA62".into(),
                head: "22EA63".into(),
            }]
        );
        assert!(explanation.internal);
        assert!(explanation.lid.contains("Suspend"), "{}", explanation.lid);
    }
}
