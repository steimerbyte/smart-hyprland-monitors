//! D-Bus-Backend des Daemons: Config, Protokoll und Hyprland-IPC hinter
//! `org.hyprland.SmartMonitors1`.
//!
//! `Output.desired` sind die Sollwerte aus der Config, `Output.current` die Werte, die
//! Hyprland wirklich anlegt (IPC, nicht das Protokoll).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use shm_dbus as dbus;

use crate::config::{self, Config, Rule, Transform};
use crate::engine;
use crate::hypr::{Ipc, MonitorInfo};
use crate::roles::{self, RolePlan};
use crate::state::StateFile;
use crate::wlr::{Client, HeadChange, HeadView, ModeSel};

pub struct Service {
    ipc: Ipc,
    config_path: PathBuf,
    state_path: PathBuf,
    inner: Mutex<Inner>,
}

struct Inner {
    config: Config,
    client: Client,
    effective: Option<bool>,
    lid_policy: lid::LidPolicy,
    lid_only_without_external: bool,
    /// B3: der letzte Restore hat nichts bewirkt — nicht endlos wiederholen.
    restore_blocked: bool,
}

impl Service {
    pub fn new(
        ipc: Ipc,
        config_path: PathBuf,
        state_path: PathBuf,
        config: Config,
        client: Client,
        effective: Option<bool>,
    ) -> Self {
        let lid_policy = config.lid.policy().unwrap_or(lid::LidPolicy::Suspend);
        let lid_only_without_external = config.lid.only_without_external();
        Self {
            ipc,
            config_path,
            state_path,
            inner: Mutex::new(Inner {
                config,
                client,
                effective,
                lid_policy,
                lid_only_without_external,
                restore_blocked: false,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Regeln gegen den Ist-Zustand halten (auch vom Ereignis-Thread benutzt).
    /// `true`, wenn dabei etwas angewendet wurde.
    ///
    /// Fehler werden nicht verschwiegen: kam eine Aenderung nicht an oder sperrt B2 den Plan,
    /// meldet das auch der D-Bus-Aufrufer.
    pub fn reconcile(&self) -> Result<bool, String> {
        let lid_closed = self.lid_closed();
        let inner = &mut *self.lock();
        let done = engine::reconcile(
            &mut inner.client,
            &self.ipc,
            &inner.config,
            &self.state_path,
            inner.effective,
            lid_closed,
        )?;
        // Die Workspace-Zuordnung haengt nicht am Anwenden der Ausgangseigenschaften:
        // sie wird auch dann durchgesetzt, wenn der Plan gesperrt ist oder Hyprland
        // keine Bestaetigung schickt.
        self.sync_workspaces(inner, &done.plan.roles)?;
        if let Some(reason) = &done.plan.blocked {
            return Err(format!("Plan nicht angewendet — {reason}"));
        }
        if let Some(outcome) = &done.outcome
            && !outcome.verified()
        {
            let open: Vec<String> = outcome
                .unmet
                .iter()
                .map(|(head, items)| format!("{head}: {}", items.join("; ")))
                .collect();
            return Err(format!(
                "Aenderungen nicht angekommen — vermutlich haelt ein anderer \
                 wlr-output-management-Client die Eintraege ({})",
                open.join(" | ")
            ));
        }
        // Der Zustand ist jetzt verifiziert — ein frueherer wirkungsloser Restore darf neu.
        inner.restore_blocked = false;
        let applied = done.outcome.is_some();
        if applied {
            after_apply();
        }
        self.restore_if_all_off(inner, lid_closed)?;
        Ok(applied)
    }

    /// Die Workspace-Zuordnung zur Laufzeit durchsetzen (D1).
    ///
    /// Geschrieben wird nur, was sich aendert: eine Regel, deren Monitor vom Ziel
    /// abweicht, und ein Workspace, der auf einem anderen Ausgang liegt. Sonst wird
    /// nichts angefasst — kein Reload, keine Bewegung ohne Grund.
    ///
    /// Die Zuordnung haengt an der Rollenvergabe, die ueber die Identitaet laeuft: eine
    /// Neu-Enumeration (DP-5 -> DP-7) aendert deshalb nur den Zielausgang, nicht die
    /// Rolle.
    fn sync_workspaces(&self, inner: &mut Inner, roles: &RolePlan) -> Result<(), String> {
        if inner.config.arrange.rescue() {
            // Im Rettungsmodus geht es um das Bild, nicht um die Workspaces.
            return Ok(());
        }
        let targets = roles::workspace_targets(&inner.config, roles);
        let report = roles::sync_workspaces(&self.ipc, &targets)?;
        if report.changed() {
            eprintln!(
                "shmd: Workspace-Zuordnung: {} Regeln geschrieben, {} Workspaces verschoben",
                report.written.len(),
                report.moved.len()
            );
        }
        Ok(())
    }

    /// Deckelzustand aus logind. Nicht lesbar (kein logind, z. B. im E2E) heisst „offen":
    /// dann unterdrueckt der Plan nichts.
    fn lid_closed(&self) -> bool {
        lid::lid_closed().unwrap_or(false)
    }

    /// B3: Hat ein fremder Akteur alle Ausgaenge ausgeschaltet, die der letzte gute Zustand
    /// aktiv hatte, dann diesen Zustand wiederherstellen.
    fn restore_if_all_off(&self, inner: &mut Inner, lid_closed: bool) -> Result<(), String> {
        let connected = self.ipc.monitors_all()?;
        // Ohne Aufzeichnung gibt es nichts wiederherzustellen.
        let Ok(state) = StateFile::read(&self.state_path) else {
            return Ok(());
        };
        if !engine::all_outputs_off(&state, &connected) {
            return Ok(());
        }
        if inner.restore_blocked {
            eprintln!("shmd: Restore uebersprungen — der letzte Restore war wirkungslos");
            return Ok(());
        }
        let Some(changes) = engine::restore_changes(&state, &connected, lid_closed) else {
            eprintln!("shmd: alles aus, aber kein verifizierter aktiver Ausgang — kein Restore");
            return Ok(());
        };
        let names: Vec<&str> = changes.keys().map(|k| k.as_str()).collect();
        eprintln!("shmd: alle Ausgaenge aus — Restore aus dem letzten guten Zustand: {names:?}");
        let outcome = match engine::apply_changes(&mut inner.client, &self.ipc, &changes) {
            Ok(outcome) => outcome,
            Err(e) => {
                inner.restore_blocked = true;
                return Err(format!("Restore fehlgeschlagen: {e}"));
            }
        };
        let open: Vec<String> = outcome
            .unmet
            .iter()
            .map(|(head, items)| format!("{head}: {}", items.join("; ")))
            .collect();
        let after = self.ipc.monitors_all()?;
        if !engine::restore_had_effect(&after) {
            // Nichts kam zurueck: nicht bei jedem Ereignis wiederholen.
            inner.restore_blocked = true;
            return Err(format!(
                "Restore wirkungslos — kein Ausgang kam zurueck ({})",
                open.join(" | ")
            ));
        }
        if open.is_empty() {
            eprintln!("shmd: Restore verifiziert");
            return Ok(());
        }
        Err(format!("Restore mit Abweichungen ({})", open.join(" | ")))
    }

    /// Was beim geschlossenen Deckel zu tun ist.
    pub fn lid_action(&self) -> lid::Action {
        let (policy, only) = {
            let inner = self.lock();
            (inner.lid_policy, inner.lid_only_without_external)
        };
        let external = self.external_active().unwrap_or(false);
        lid::evaluate(policy, only, external)
    }

    fn external_active(&self) -> Result<bool, String> {
        Ok(self
            .ipc
            .monitors()?
            .iter()
            .any(|m| !m.disabled && !engine::is_internal(&m.name)))
    }

    /// L1: Der Deckel schaltet das interne Panel auf wlr-Ebene an/aus; DPMS ist nur noch die
    /// Rueckfallebene. Die Meldung nennt, was wirklich angekommen ist.
    pub fn panel(&self, on: bool) -> Result<String, String> {
        let inner = &mut *self.lock();
        engine::apply_lid_panel(&mut inner.client, &self.ipc, on)
    }

    fn snapshot(&self) -> Result<Vec<dbus::Output>, dbus::Error> {
        let mut inner = self.lock();
        inner.client.refresh().map_err(dbus::Error::Failed)?;
        let heads = inner.client.heads();
        let monitors = self.ipc.monitors().map_err(dbus::Error::Failed)?;
        // Die Sollwerte folgen demselben Layout-Versatz wie der Plan — sonst zeigte der
        // Status Abweichungen, die der Plan gar nicht sieht.
        let shift = engine::layout_shift(&inner.config, &heads);
        // Im Rettungsmodus kommen die Sollwerte aus dem Rettungsziel, nicht aus den Regeln.
        let rescue = inner
            .config
            .arrange
            .rescue()
            .then(|| engine::rescue_changes(&heads, &monitors));
        Ok(heads
            .iter()
            .map(|head| {
                output_of(
                    head,
                    &monitors,
                    &inner.config,
                    shift,
                    rescue.as_ref().and_then(|r| r.get(&head.name)),
                )
            })
            .collect())
    }

    fn set(&self, name: &str, patch: &dbus::OutputPatch) -> Result<(), dbus::Error> {
        let mut inner = self.lock();
        inner.client.refresh().map_err(dbus::Error::Failed)?;
        let heads = inner.client.heads();
        let head = heads
            .iter()
            .find(|h| h.name == name)
            .ok_or_else(|| {
                dbus::Error::NoSuchOutput(format!("Ausgang {name:?} gibt es nicht"))
            })?
            .clone();
        let change = change_of(patch, &head)?;
        let mut changes = HashMap::new();
        changes.insert(name.to_string(), change);
        let monitors = self.ipc.monitors().map_err(dbus::Error::Failed)?;
        let previous = StateFile::read(&self.state_path).ok();
        let snapshot = engine::snapshot_before(
            &heads,
            &monitors,
            &inner.config,
            inner.effective,
            &changes,
            &self.state_path,
        )
        .map_err(dbus::Error::Failed)?;
        let outcome = engine::apply_changes(&mut inner.client, &self.ipc, &changes)
            .map_err(dbus::Error::Failed)?;
        if let Some((head, unmet)) = outcome.unmet.first() {
            return Err(dbus::Error::Failed(format!("{head}: {}", unmet.join("; "))));
        }
        let monitors = self.ipc.monitors().map_err(dbus::Error::Failed)?;
        let wants_off = patch.enabled == Some(false);
        let mut state = engine::build_state(
            &inner.client.heads(),
            &monitors,
            &inner.config,
            inner.effective,
            engine::good_by(Some(&outcome), &|target: &str| wants_off && target == name),
        );
        engine::keep_good(previous.as_ref(), &mut state);
        state.undo = Some(snapshot);
        state.write(&self.state_path).map_err(dbus::Error::Failed)
    }

    /// A3: den letzten Schnappschuss zuruecknehmen.
    fn undo(&self) -> Result<Vec<String>, dbus::Error> {
        let inner = &mut *self.lock();
        let report = engine::undo(
            &mut inner.client,
            &self.ipc,
            &inner.config,
            &self.state_path,
            inner.effective,
        )
        .map_err(dbus::Error::Failed)?;
        let Some(report) = report else {
            return Err(dbus::Error::NoUndo(
                "kein Schnappschuss vorhanden — es wurde nichts angewendet".to_string(),
            ));
        };
        if let Some((head, items)) = report.unmet.first() {
            return Err(dbus::Error::Failed(format!(
                "Zuruecknehmen nicht angekommen — {head}: {}",
                items.join("; ")
            )));
        }
        Ok(report.restored)
    }
}

impl dbus::Backend for Service {
    fn list_outputs(&self) -> Result<Vec<dbus::Output>, dbus::Error> {
        self.snapshot()
    }

    fn get_output(&self, name: &str) -> Result<dbus::Output, dbus::Error> {
        self.snapshot()?
            .into_iter()
            .find(|o| o.name == name)
            .ok_or_else(|| dbus::Error::NoSuchOutput(format!("Ausgang {name:?} gibt es nicht")))
    }

    fn set_output(&self, name: &str, patch: dbus::OutputPatch) -> Result<(), dbus::Error> {
        self.set(name, &patch)
    }

    fn apply(&self) -> Result<bool, dbus::Error> {
        self.reconcile().map_err(dbus::Error::Failed)
    }

    fn undo(&self) -> Result<Vec<String>, dbus::Error> {
        Service::undo(self)
    }

    fn reload(&self) -> Result<bool, dbus::Error> {
        let config = Config::load(&self.config_path).map_err(dbus::Error::Failed)?;
        {
            let mut inner = self.lock();
            inner.lid_policy = config.lid.policy().map_err(dbus::Error::Failed)?;
            inner.lid_only_without_external = config.lid.only_without_external();
            inner.config = config;
        }
        self.reconcile().map_err(dbus::Error::Failed)
    }

    fn set_lid_policy(
        &self,
        policy: &str,
        only_without_external: bool,
    ) -> Result<(), dbus::Error> {
        let policy = parse_policy(policy)?;
        let mut inner = self.lock();
        inner.lid_policy = policy;
        inner.lid_only_without_external = only_without_external;
        Ok(())
    }

    fn status(&self) -> dbus::Status {
        let inner = self.lock();
        dbus::Status {
            manager: "shmd".to_string(),
            other_manager: inner.effective == Some(false),
            version: env!("CARGO_PKG_VERSION").to_string(),
            lid_policy: policy_name(inner.lid_policy).to_string(),
            lid_only_without_external: inner.lid_only_without_external,
            workspaces_enabled: inner.config.workspaces.enabled(),
        }
    }

    fn list_workspaces(&self) -> Result<Vec<dbus::WorkspaceGroup>, dbus::Error> {
        self.check_workspaces_enabled()?;
        let mut inner = self.lock();
        inner.client.refresh().map_err(dbus::Error::Failed)?;
        let heads = inner.client.heads();
        let monitors = self.ipc.monitors().map_err(dbus::Error::Failed)?;
        let workspaces = self.ipc.workspaces().map_err(dbus::Error::Failed)?;
        let plan = roles::assign(&inner.config, &engine::candidates(&heads, &monitors));
        let options = crate::workspaces::WorkspaceOptions::from_config(&inner.config);
        let groups = crate::workspaces::build(&plan, &monitors, &workspaces, &options);
        Ok(groups
            .into_iter()
            .map(|group| dbus::WorkspaceGroup {
                role: group.role,
                output: group.output,
                workspaces: group
                    .workspaces
                    .into_iter()
                    .map(|entry| dbus::WorkspaceEntry {
                        address: entry.address,
                        label: entry.label,
                        active: entry.active,
                        occupied: entry.occupied,
                        windows: entry.windows as u32,
                    })
                    .collect(),
            })
            .collect())
    }

    fn focus_workspace(&self, address: &str) -> Result<bool, dbus::Error> {
        self.check_workspaces_enabled()?;
        self.dispatch_workspace(&crate::workspaces::focus_call(address))
    }

    fn move_workspace(&self, address: &str, monitor: &str) -> Result<bool, dbus::Error> {
        self.check_workspaces_enabled()?;
        self.dispatch_workspace(&crate::workspaces::move_call(address, monitor))
    }

    fn toggle_special_workspace(&self) -> Result<bool, dbus::Error> {
        self.check_workspaces_enabled()?;
        self.dispatch_workspace(&crate::workspaces::toggle_special_call())
    }

    fn rename_workspace(&self, address: &str, name: &str) -> Result<bool, dbus::Error> {
        self.check_workspaces_enabled()?;
        if name.trim().is_empty() {
            return Err(dbus::Error::Failed(
                "leerer Name — Workspace nicht umbenannt".to_string(),
            ));
        }
        self.dispatch_workspace(&crate::workspaces::rename_call(address, name))
    }

    fn set_role(&self, output: &str, role: &str) -> Result<bool, dbus::Error> {
        self.check_workspaces_enabled()?;
        // Leere Rolle = entfernen („automatisch"); sonst muss sie gueltig sein.
        if !role.is_empty() && !crate::config::valid_role(role) {
            return Err(dbus::Error::InvalidArgs(format!(
                "role {role:?}: erlaubt sind Buchstaben, Ziffern, `-` und `_`"
            )));
        }
        // Identität aus dem laufenden Zustand: der Daemon kennt make/model/serial.
        let mut inner = self.lock();
        inner.client.refresh().map_err(dbus::Error::Failed)?;
        let heads = inner.client.heads();
        let head = heads
            .iter()
            .find(|h| h.name == output)
            .ok_or_else(|| dbus::Error::NoSuchOutput(format!("Ausgang {output:?} gibt es nicht")))?
            .clone();
        let head_id = crate::config::HeadId {
            name: head.name.clone(),
            make: head.make.clone(),
            model: head.model.clone(),
            serial: head.serial.clone(),
        };
        drop(inner);
        // Unter der Schreibsperre lesen, editieren, validieren und schreiben (Blocker c+e).
        let path = self.config_path.clone();
        let result = crate::config_edit::with_config_lock(&path, |text| {
            // Blocker c: erst die ** Wirksame** Regel finden — Rule::matches-Semantik,
            // nicht das rohe Textpattern. Ein explizites `model = ""` ist ein
            // gesetztes Feld und muss exakt passen.
            let config = crate::config::Config::parse(text, &path)
                .map_err(|e| format!("Config {}: {e}", path.display()))?;
            let rule = config
                .rule_for(&head_id)
                .ok_or_else(|| "keine Regel fuer diesen Ausgang".to_string())?;
            if !rule.has_identity() {
                // Eine leere Regel (ohne Identitätsfeld) matched nicht — sie kann nicht
                // bearbeitet werden; Regeln anlegen ist erst 0.7.0.
                return Err(
                    "keine Regel fuer diesen Ausgang — Regel anlegen ist 0.7.0".to_string(),
                );
            }
            if role.is_empty() {
                // Rolle entfernen: die `role`-Zeile geht weg, nicht leer.
                crate::config_edit::remove_output_role_text(text, &head_id)
            } else {
                crate::config_edit::set_output_role_text(text, &head_id, role)
            }
        });
        result.map_err(dbus::Error::Failed)?;
        // Neu laden und zuordnen — wie `shm reload`.
        //
        // Der Rueckgabewert ist die Rolle, **nicht** das `applied`-Flag des Reconcile:
        // `reload()` liefert `reconcile()`, also „Ausgangseigenschaften angewendet" — bei
        // unveraenderten Ausgaengen `false`, obwohl die Rollaenderung erfolgt und
        // persistiert ist. Der Fehlerweg bleibt der Reconcile-Weg.
        self.reload()?;
        Ok(true)
    }
}

impl Service {
    /// Gate für die Workspace-Steuerung: ohne `workspaces.enabled` keine Aktion.
    fn check_workspaces_enabled(&self) -> Result<(), dbus::Error> {
        let inner = self.lock();
        if inner.config.workspaces.enabled() {
            return Ok(());
        }
        Err(dbus::Error::NotEnabled(
            dbus::WORKSPACES_DISABLED.to_string(),
        ))
    }

    /// Ein Lua-Call über den IPC — die Antwort von Hyprland entscheidet.
    fn dispatch_workspace(&self, call: &str) -> Result<bool, dbus::Error> {
        let reply = self.ipc.dispatch(call).map_err(dbus::Error::Failed)?;
        if crate::workspaces::dispatch_failed(&reply) {
            return Err(dbus::Error::Failed(reply.trim().to_string()));
        }
        Ok(true)
    }
}

/// Nach einer angewendeten Aenderung: Workspace-Rollen/Plugin-Optionen neu rechnen.
/// Der Hook ist der fruehere `kanshi-applied`-Pfad; fehlt er, passiert nichts.
pub fn after_apply() {
    let hook = std::env::var("SHM_AFTER_APPLY").unwrap_or_else(|_| {
        format!(
            "{}/.local/bin/monitor-sync",
            std::env::var("HOME").unwrap_or_default()
        )
    });
    let path = std::path::Path::new(&hook);
    if !path.is_file() {
        return;
    }
    // Detached: monitor-sync braucht Sekunden (Reload + Plugin-Init) und darf die
    // D-Bus-Antwort nicht blockieren.
    if let Err(e) = std::process::Command::new(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        eprintln!("shmd: {hook}: {e}");
    }
}

pub fn policy_name(policy: lid::LidPolicy) -> &'static str {
    match policy {
        lid::LidPolicy::Ignore => "ignore",
        lid::LidPolicy::Suspend => "suspend",
        lid::LidPolicy::LockSuspend => "lock-suspend",
    }
}

fn parse_policy(policy: &str) -> Result<lid::LidPolicy, dbus::Error> {
    match policy {
        "ignore" => Ok(lid::LidPolicy::Ignore),
        "suspend" => Ok(lid::LidPolicy::Suspend),
        "lock-suspend" => Ok(lid::LidPolicy::LockSuspend),
        other => Err(dbus::Error::InvalidArgs(format!(
            "policy {other:?}: erlaubt sind \"ignore\", \"suspend\", \"lock-suspend\""
        ))),
    }
}

fn output_of(
    head: &HeadView,
    monitors: &[MonitorInfo],
    config: &Config,
    shift: (i32, i32),
    rescue: Option<&HeadChange>,
) -> dbus::Output {
    let current = current_of(head, monitors);
    let desired = match rescue {
        Some(change) => desired_of_change(change, &current, head),
        None => match config.rule_for(&head.head_id()) {
            Some(rule) => desired_of(rule, &current, head, shift),
            None => current.clone(),
        },
    };
    dbus::Output {
        name: head.name.clone(),
        description: head.description.clone(),
        make: head.make.clone(),
        model: head.model.clone(),
        serial: head.serial.clone(),
        desired,
        current,
    }
}

/// Sollwerte aus einer Aenderung — fuer den Rettungsmodus, der keine Regeln anwendet.
fn desired_of_change(
    change: &HeadChange,
    current: &dbus::OutputState,
    head: &HeadView,
) -> dbus::OutputState {
    let mut state = current.clone();
    if let Some(enabled) = change.enabled {
        state.enabled = enabled;
    }
    if change.mode.is_some() {
        state.mode = mode_string(head, "preferred");
    }
    if let Some((x, y)) = change.position {
        state.position = format!("{x}x{y}");
    }
    if let Some(scale) = change.scale {
        state.scale = scale;
    }
    if let Some(transform) = change.transform {
        state.transform = engine::transform_name(transform);
    }
    if let Some(vrr) = change.vrr {
        state.vrr = vrr;
    }
    state
}

/// Istwerte aus Hyprlands IPC; das Protokoll ist nur der Rueckfall.
fn current_of(head: &HeadView, monitors: &[MonitorInfo]) -> dbus::OutputState {
    match monitors.iter().find(|m| m.name == head.name) {
        Some(m) => dbus::OutputState {
            enabled: !m.disabled,
            mode: format!("{}x{}", m.width, m.height),
            refresh: m.refresh_rate,
            position: format!("{}x{}", m.x, m.y),
            scale: m.scale,
            transform: engine::transform_name(m.transform),
            vrr: m.vrr,
        },
        None => {
            let mode = head.current_mode.as_ref();
            dbus::OutputState {
                enabled: head.enabled,
                mode: format!(
                    "{}x{}",
                    mode.map(|m| m.width).unwrap_or(0),
                    mode.map(|m| m.height).unwrap_or(0)
                ),
                refresh: mode
                    .map(|m| m.refresh_mhz as f64 / 1000.0)
                    .unwrap_or(0.0),
                position: format!("{}x{}", head.position.0, head.position.1),
                scale: head.scale,
                transform: engine::transform_name(head.transform),
                vrr: head.vrr,
            }
        }
    }
}

fn desired_of(
    rule: &Rule,
    current: &dbus::OutputState,
    head: &HeadView,
    shift: (i32, i32),
) -> dbus::OutputState {
    let mut state = current.clone();
    if let Some(enabled) = rule.enabled {
        state.enabled = enabled;
    }
    if let Some(mode) = &rule.mode {
        state.mode = mode_string(head, mode);
    }
    if let Some(refresh) = rule.refresh {
        state.refresh = refresh;
    }
    if let Some(position) = rule.position {
        state.position = format!("{}x{}", position[0] - shift.0, position[1] - shift.1);
    }
    if let Some(scale) = rule.scale {
        state.scale = scale;
    }
    if let Some(transform) = &rule.transform
        && let Ok(raw) = transform.to_wlr()
    {
        state.transform = engine::transform_name(raw);
    }
    if let Some(vrr) = rule.vrr {
        state.vrr = vrr;
    }
    state
}

fn mode_string(head: &HeadView, mode: &str) -> String {
    match config::parse_mode(mode) {
        Ok(config::ModeSpec::Size { width, height }) => format!("{width}x{height}"),
        Ok(config::ModeSpec::Preferred) => head
            .modes
            .iter()
            .find(|m| m.preferred)
            .or(head.current_mode.as_ref())
            .map(|m| format!("{}x{}", m.width, m.height))
            .unwrap_or_else(|| mode.to_string()),
        Err(_) => mode.to_string(),
    }
}

fn change_of(patch: &dbus::OutputPatch, head: &HeadView) -> Result<HeadChange, dbus::Error> {
    let mut change = HeadChange {
        enabled: patch.enabled,
        vrr: patch.vrr,
        ..HeadChange::default()
    };
    if let Some(scale) = patch.scale {
        if !(scale > 0.0 && scale <= 10.0) {
            return Err(dbus::Error::InvalidArgs(format!(
                "scale {scale}: erlaubt ist 0 < scale <= 10"
            )));
        }
        change.scale = Some(scale);
    }
    if let Some(position) = &patch.position {
        change.position = Some(parse_position(position)?);
    }
    if let Some(transform) = &patch.transform {
        change.transform = Some(
            Transform::Name(transform.clone())
                .to_wlr()
                .map_err(dbus::Error::InvalidArgs)?,
        );
    }
    let refresh_mhz = patch.refresh.map(|hz| (hz * 1000.0).round() as i32);
    match &patch.mode {
        Some(mode) => {
            change.mode = Some(match config::parse_mode(mode).map_err(dbus::Error::InvalidArgs)? {
                config::ModeSpec::Preferred => ModeSel::Preferred,
                config::ModeSpec::Size { width, height } => ModeSel::Size {
                    width,
                    height,
                    refresh_mhz,
                },
            });
        }
        None => {
            // refresh ohne mode: den aktuellen Modus mit der neuen Rate setzen.
            if let Some(hz) = refresh_mhz
                && let Some(mode) = head.current_mode.as_ref()
            {
                change.mode = Some(ModeSel::Size {
                    width: mode.width,
                    height: mode.height,
                    refresh_mhz: Some(hz),
                });
            }
        }
    }
    Ok(change)
}

/// `"0x0"`, auch mit negativen Zahlen.
pub fn parse_position(text: &str) -> Result<(i32, i32), dbus::Error> {
    let text = text.trim();
    let (x, y) = text.split_once('x').ok_or_else(|| {
        dbus::Error::InvalidArgs(format!("position {text:?}: erwartet XxY"))
    })?;
    let parse = |s: &str| {
        s.trim().parse::<i32>().map_err(|_| {
            dbus::Error::InvalidArgs(format!("position {text:?}: {s:?} ist keine Zahl"))
        })
    };
    Ok((parse(x)?, parse(y)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_parses_signed_values() {
        assert_eq!(parse_position("0x0").unwrap(), (0, 0));
        assert_eq!(parse_position("-1920x1080").unwrap(), (-1920, 1080));
        assert!(parse_position("12,34").is_err());
    }

    #[test]
    fn internal_panels_are_recognised() {
        assert!(engine::is_internal("eDP-1"));
        assert!(engine::is_internal("LVDS-1"));
        assert!(!engine::is_internal("DP-5"));
        assert!(!engine::is_internal("HDMI-A-1"));
    }

    #[test]
    fn lid_policy_strings_map_to_the_enum() {
        assert_eq!(parse_policy("ignore").unwrap(), lid::LidPolicy::Ignore);
        assert_eq!(parse_policy("suspend").unwrap(), lid::LidPolicy::Suspend);
        assert_eq!(
            parse_policy("lock-suspend").unwrap(),
            lid::LidPolicy::LockSuspend
        );
        assert!(parse_policy("bumm").is_err());
    }
}
