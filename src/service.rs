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
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Regeln gegen den Ist-Zustand halten (auch vom Ereignis-Thread benutzt).
    /// `true`, wenn dabei etwas angewendet wurde.
    pub fn reconcile(&self) -> Result<bool, String> {
        let inner = &mut *self.lock();
        let done = engine::reconcile(
            &mut inner.client,
            &self.ipc,
            &inner.config,
            &self.state_path,
            inner.effective,
        )?;
        let applied = done.outcome.is_some();
        if applied {
            after_apply();
        }
        Ok(applied)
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

    /// DPMS am internen Panel. Beim Oeffnen wieder an.
    pub fn panel(&self, on: bool) -> Result<(), String> {
        // Hyprland 0.57 uebersetzt `hyprctl dispatch X` nach `hl.dispatch(X)`; die
        // klassische Form `dpms off eDP-1` ist damit ein Lua-Syntaxfehler und wird
        // still verworfen (2026-12-05 am geschlossenen Deckel passiert).
        let action = if on { "enable" } else { "disable" };
        for monitor in self
            .ipc
            .monitors()?
            .iter()
            .filter(|m| engine::is_internal(&m.name))
        {
            let call = format!(
                "hl.dsp.dpms({{ monitor = \"{}\", action = \"{action}\" }})",
                monitor.name
            );
            self.ipc.dispatch(&call).map_err(|e| format!("DPMS {}: {e}", monitor.name))?;
        }
        Ok(())
    }

    fn snapshot(&self) -> Result<Vec<dbus::Output>, dbus::Error> {
        let mut inner = self.lock();
        inner.client.refresh().map_err(dbus::Error::Failed)?;
        let heads = inner.client.heads();
        let monitors = self.ipc.monitors().map_err(dbus::Error::Failed)?;
        Ok(heads
            .iter()
            .map(|head| output_of(head, &monitors, &inner.config))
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
        let outcome = engine::apply_changes(&mut inner.client, &self.ipc, &changes)
            .map_err(dbus::Error::Failed)?;
        if let Some((head, unmet)) = outcome.unmet.first() {
            return Err(dbus::Error::Failed(format!("{head}: {}", unmet.join("; "))));
        }
        let monitors = self.ipc.monitors().map_err(dbus::Error::Failed)?;
        let state = engine::build_state(
            &inner.client.heads(),
            &monitors,
            &inner.config,
            inner.effective,
        );
        state.write(&self.state_path).map_err(dbus::Error::Failed)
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

    fn apply(&self) -> Result<(), dbus::Error> {
        self.reconcile().map(|_| ()).map_err(dbus::Error::Failed)
    }

    fn reload(&self) -> Result<(), dbus::Error> {
        let config = Config::load(&self.config_path).map_err(dbus::Error::Failed)?;
        {
            let mut inner = self.lock();
            inner.lid_policy = config.lid.policy().map_err(dbus::Error::Failed)?;
            inner.lid_only_without_external = config.lid.only_without_external();
            inner.config = config;
        }
        self.reconcile().map(|_| ()).map_err(dbus::Error::Failed)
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
        }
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

fn output_of(head: &HeadView, monitors: &[MonitorInfo], config: &Config) -> dbus::Output {
    let current = current_of(head, monitors);
    let desired = match config.rule_for(&head.head_id()) {
        Some(rule) => desired_of(rule, &current, head),
        None => current.clone(),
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

fn desired_of(rule: &Rule, current: &dbus::OutputState, head: &HeadView) -> dbus::OutputState {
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
        state.position = format!("{}x{}", position[0], position[1]);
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
