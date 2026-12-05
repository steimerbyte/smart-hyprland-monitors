//! wlr-output-management-Client: Heads und Modi lesen, Konfigurationen anwenden.
//!
//! Zwei Dinge aus M0 sind hier wichtig:
//! - `test` ist in Hyprland ein Stub und `succeeded` kommt immer — der Erfolg wird
//!   deshalb nicht hier, sondern in `engine` ueber Hyprland-IPC geprueft.
//! - Nicht erwaehnte Heads fasst Hyprland nicht an; ein Head, fuer den nur
//!   `enable_head` ohne Eigenschaften geschickt wird, bekommt aber die Geometrie aus
//!   Hyprlands eigener Regel (Auto-Anordnung). Deshalb schickt `apply` fuer jeden Head
//!   explizite Werte: die aktuellen (aus IPC) plus die gewuenschten Aenderungen.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, event_created_child,
};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

use crate::config::HeadId;

/// Hoechste Version, die die Bindings in wayland-protocols-wlr 0.3 kennen.
pub const MAX_KNOWN_VERSION: u32 = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct ModeInfo {
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
    pub preferred: bool,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HeadView {
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    pub enabled: bool,
    pub position: (i32, i32),
    pub transform: u32,
    pub scale: f64,
    pub vrr: bool,
    pub current_mode: Option<ModeInfo>,
    pub modes: Vec<ModeInfo>,
}

impl HeadView {
    pub fn head_id(&self) -> HeadId {
        HeadId {
            name: self.name.clone(),
            make: self.make.clone(),
            model: self.model.clone(),
            serial: self.serial.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModeSel {
    Preferred,
    Size {
        width: i32,
        height: i32,
        refresh_mhz: Option<i32>,
    },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeadChange {
    pub enabled: Option<bool>,
    pub mode: Option<ModeSel>,
    pub position: Option<(i32, i32)>,
    pub scale: Option<f64>,
    pub transform: Option<u32>,
    pub vrr: Option<bool>,
}

/// Aktueller Zustand eines Heads, wie er in die Konfiguration geschrieben wird.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadBase {
    pub enabled: bool,
    pub position: (i32, i32),
    pub transform: u32,
    pub scale: f64,
    pub vrr: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Succeeded,
    Failed,
    Cancelled,
}

impl Status {
    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Succeeded => "succeeded",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }
}

/// Loest eine Moduswahl gegen die vom Head gemeldeten Modi auf.
pub fn resolve_mode(head: &HeadView, sel: &ModeSel) -> Result<ModeInfo, String> {
    if head.modes.is_empty() {
        // Hyprland meldet fuer Heads ohne Modi einen leeren Satz; dann bleibt nur
        // set_custom_mode, und die Werte kommen aus der Anfrage selbst.
        return Ok(match sel {
            ModeSel::Preferred => ModeInfo {
                width: 0,
                height: 0,
                refresh_mhz: 0,
                preferred: false,
                current: false,
            },
            ModeSel::Size {
                width,
                height,
                refresh_mhz,
            } => ModeInfo {
                width: *width,
                height: *height,
                refresh_mhz: refresh_mhz.unwrap_or(0),
                preferred: false,
                current: false,
            },
        });
    }
    let list = || {
        head.modes
            .iter()
            .map(|m| format!("{}x{}@{:.3}Hz", m.width, m.height, m.refresh_mhz as f64 / 1000.0))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match sel {
        ModeSel::Preferred => head
            .modes
            .iter()
            .find(|m| m.preferred)
            .cloned()
            .ok_or_else(|| format!("{}: kein bevorzugter Modus gemeldet ({})", head.name, list())),
        ModeSel::Size {
            width,
            height,
            refresh_mhz,
        } => {
            let matching = head
                .modes
                .iter()
                .filter(|m| m.width == *width && m.height == *height);
            match refresh_mhz {
                Some(mhz) => matching
                    .filter(|m| (m.refresh_mhz - mhz).abs() <= 2)
                    .max_by_key(|m| m.refresh_mhz)
                    .cloned()
                    .ok_or_else(|| {
                        format!(
                            "{}: kein Modus {}x{}@{:.3}Hz ({})",
                            head.name,
                            width,
                            height,
                            *mhz as f64 / 1000.0,
                            list()
                        )
                    }),
                None => matching
                    .max_by_key(|m| m.refresh_mhz)
                    .cloned()
                    .ok_or_else(|| format!("{}: kein Modus {}x{} ({})", head.name, width, height, list())),
            }
        }
    }
}

#[derive(Default)]
struct RawMode {
    proxy: Option<ZwlrOutputModeV1>,
    width: Option<i32>,
    height: Option<i32>,
    refresh_mhz: Option<i32>,
    preferred: bool,
    current: bool,
}

struct RawHead {
    proxy: ZwlrOutputHeadV1,
    name: String,
    description: String,
    make: String,
    model: String,
    serial: String,
    enabled: Option<bool>,
    current_mode: Option<u32>,
    position: Option<(i32, i32)>,
    transform: Option<u32>,
    scale: Option<f64>,
    adaptive_sync: Option<u32>,
    modes: Vec<u32>,
    finished: bool,
}

struct App {
    t0: Instant,
    verbose: bool,
    requested_version: Option<u32>,
    offered_version: u32,
    bound_version: u32,
    manager: Option<ZwlrOutputManagerV1>,
    serial: Option<u32>,
    heads: HashMap<u32, RawHead>,
    head_order: Vec<u32>,
    modes: HashMap<u32, RawMode>,
    status: Option<Status>,
    log: Vec<String>,
}

impl App {
    fn new(verbose: bool, requested_version: Option<u32>) -> Self {
        Self {
            t0: Instant::now(),
            verbose,
            requested_version,
            offered_version: 0,
            bound_version: 0,
            manager: None,
            serial: None,
            heads: HashMap::new(),
            head_order: Vec::new(),
            modes: HashMap::new(),
            status: None,
            log: Vec::new(),
        }
    }

    fn log(&mut self, message: impl Into<String>) {
        let line = format!(
            "T+{:>5}ms {}",
            self.t0.elapsed().as_millis(),
            message.into()
        );
        if self.verbose {
            eprintln!("{line}");
        }
        self.log.push(line);
    }
}

fn head_id(head: &ZwlrOutputHeadV1) -> u32 {
    head.id().protocol_id()
}

fn transform_to_u32(value: WEnum<wl_output::Transform>) -> u32 {
    match value {
        WEnum::Value(v) => v as u32,
        WEnum::Unknown(raw) => raw,
    }
}

fn transform_from_u32(raw: u32) -> wl_output::Transform {
    match raw {
        0 => wl_output::Transform::Normal,
        1 => wl_output::Transform::_90,
        2 => wl_output::Transform::_180,
        3 => wl_output::Transform::_270,
        4 => wl_output::Transform::Flipped,
        5 => wl_output::Transform::Flipped90,
        6 => wl_output::Transform::Flipped180,
        7 => wl_output::Transform::Flipped270,
        other => panic!("ungueltiger Transform-Wert {other}"),
    }
}

fn adaptive_to_u32(value: WEnum<zwlr_output_head_v1::AdaptiveSyncState>) -> u32 {
    match value {
        WEnum::Value(v) => v as u32,
        WEnum::Unknown(raw) => raw,
    }
}

fn adaptive_from_u32(raw: u32) -> zwlr_output_head_v1::AdaptiveSyncState {
    match raw {
        0 => zwlr_output_head_v1::AdaptiveSyncState::Disabled,
        1 => zwlr_output_head_v1::AdaptiveSyncState::Enabled,
        other => panic!("ungueltiger Adaptive-Sync-Wert {other}"),
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "zwlr_output_manager_v1"
        {
            state.offered_version = version;
            state.bound_version = version
                .min(MAX_KNOWN_VERSION)
                .min(state.requested_version.unwrap_or(u32::MAX));
            state.log(format!(
                "registry: zwlr_output_manager_v1 angeboten={version} gebunden={}",
                state.bound_version
            ));
            state.manager = Some(proxy.bind(name, state.bound_version, qh, ()));
        }
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => {
                let id = head_id(&head);
                state.head_order.push(id);
                state.heads.insert(
                    id,
                    RawHead {
                        proxy: head,
                        name: String::new(),
                        description: String::new(),
                        make: String::new(),
                        model: String::new(),
                        serial: String::new(),
                        enabled: None,
                        current_mode: None,
                        position: None,
                        transform: None,
                        scale: None,
                        adaptive_sync: None,
                        modes: Vec::new(),
                        finished: false,
                    },
                );
                state.log(format!("manager.head id={id}"));
            }
            zwlr_output_manager_v1::Event::Done { serial } => {
                state.serial = Some(serial);
                state.log(format!("manager.done serial={serial}"));
            }
            zwlr_output_manager_v1::Event::Finished => {
                state.log("manager.finished (Compositor beendet den Manager)");
            }
            _ => {}
        }
    }

    event_created_child!(App, ZwlrOutputManagerV1, [0 => (ZwlrOutputHeadV1, ())]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for App {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = head_id(proxy);
        let name = state
            .heads
            .get(&id)
            .map(|h| h.name.clone())
            .unwrap_or_default();
        match event {
            zwlr_output_head_v1::Event::Name { name: value } => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.name = value;
                }
            }
            zwlr_output_head_v1::Event::Description { description } => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.description = description;
                }
            }
            zwlr_output_head_v1::Event::PhysicalSize { .. } => {}
            zwlr_output_head_v1::Event::Mode { mode } => {
                let mode_id = mode.id().protocol_id();
                if let Some(h) = state.heads.get_mut(&id) {
                    h.modes.push(mode_id);
                }
                state.modes.insert(
                    mode_id,
                    RawMode {
                        proxy: Some(mode),
                        ..Default::default()
                    },
                );
            }
            zwlr_output_head_v1::Event::Enabled { enabled } => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.enabled = Some(enabled != 0);
                }
            }
            zwlr_output_head_v1::Event::CurrentMode { mode } => {
                let mode_id = mode.id().protocol_id();
                if let Some(h) = state.heads.get_mut(&id) {
                    h.current_mode = Some(mode_id);
                }
                if let Some(m) = state.modes.get_mut(&mode_id) {
                    m.current = true;
                }
            }
            zwlr_output_head_v1::Event::Position { x, y } => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.position = Some((x, y));
                }
                state.log(format!("head[{name}].position {x},{y}"));
            }
            zwlr_output_head_v1::Event::Transform { transform } => {
                let raw = transform_to_u32(transform);
                if let Some(h) = state.heads.get_mut(&id) {
                    h.transform = Some(raw);
                }
                state.log(format!("head[{name}].transform {raw}"));
            }
            zwlr_output_head_v1::Event::Scale { scale } => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.scale = Some(scale);
                }
            }
            zwlr_output_head_v1::Event::Finished => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.finished = true;
                }
                state.log(format!("head[{name}].finished"));
            }
            zwlr_output_head_v1::Event::Make { make } => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.make = make;
                }
            }
            zwlr_output_head_v1::Event::Model { model } => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.model = model;
                }
            }
            zwlr_output_head_v1::Event::SerialNumber { serial_number } => {
                if let Some(h) = state.heads.get_mut(&id) {
                    h.serial = serial_number;
                }
            }
            zwlr_output_head_v1::Event::AdaptiveSync { state: sync } => {
                let raw = adaptive_to_u32(sync);
                if let Some(h) = state.heads.get_mut(&id) {
                    h.adaptive_sync = Some(raw);
                }
            }
            _ => {}
        }
    }

    event_created_child!(App, ZwlrOutputHeadV1, [3 => (ZwlrOutputModeV1, ())]);
}

impl Dispatch<ZwlrOutputModeV1, ()> for App {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = proxy.id().protocol_id();
        let Some(mode) = state.modes.get_mut(&id) else {
            return;
        };
        match event {
            zwlr_output_mode_v1::Event::Size { width, height } => {
                mode.width = Some(width);
                mode.height = Some(height);
            }
            zwlr_output_mode_v1::Event::Refresh { refresh } => mode.refresh_mhz = Some(refresh),
            zwlr_output_mode_v1::Event::Preferred => mode.preferred = true,
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let status = match event {
            zwlr_output_configuration_v1::Event::Succeeded => Status::Succeeded,
            zwlr_output_configuration_v1::Event::Failed => Status::Failed,
            zwlr_output_configuration_v1::Event::Cancelled => Status::Cancelled,
            _ => return,
        };
        state.status = Some(status);
        state.log(format!("configuration.{}", status.as_str()));
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputConfigurationHeadV1,
        _: zwlr_output_configuration_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

pub struct Client {
    queue: EventQueue<App>,
    qh: QueueHandle<App>,
    app: App,
}

impl Client {
    pub fn connect(verbose: bool, requested_version: Option<u32>) -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("Wayland: {e}"))?;
        let mut queue: EventQueue<App> = conn.new_event_queue();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut app = App::new(verbose, requested_version);
        queue.roundtrip(&mut app).map_err(|e| format!("Wayland: {e}"))?;

        let start = Instant::now();
        while app.serial.is_none() && start.elapsed() < Duration::from_secs(3) {
            queue.roundtrip(&mut app).map_err(|e| format!("Wayland: {e}"))?;
        }
        if app.serial.is_none() {
            return Err(
                "kein zwlr_output_manager_v1 gebunden — der Compositor bietet es nicht an"
                    .to_string(),
            );
        }
        Ok(Self { queue, qh, app })
    }

    pub fn offered_version(&self) -> u32 {
        self.app.offered_version
    }

    pub fn bound_version(&self) -> u32 {
        self.app.bound_version
    }

    pub fn log(&self) -> &[String] {
        &self.app.log
    }

    /// Verarbeitet anstehende Protokoll-Ereignisse.
    pub fn refresh(&mut self) -> Result<(), String> {
        self.queue
            .roundtrip(&mut self.app)
            .map_err(|e| format!("Wayland: {e}"))?;
        Ok(())
    }

    pub fn heads(&self) -> Vec<HeadView> {
        self.app
            .head_order
            .iter()
            .filter_map(|id| self.app.heads.get(id))
            .filter(|h| !h.finished)
            .map(|h| HeadView {
                name: h.name.clone(),
                description: h.description.clone(),
                make: h.make.clone(),
                model: h.model.clone(),
                serial: h.serial.clone(),
                enabled: h.enabled.unwrap_or(false),
                position: h.position.unwrap_or((0, 0)),
                transform: h.transform.unwrap_or(0),
                scale: h.scale.unwrap_or(1.0),
                vrr: h.adaptive_sync.unwrap_or(0) != 0,
                current_mode: h.current_mode.and_then(|id| self.mode_info(id)),
                modes: h.modes.iter().filter_map(|id| self.mode_info(*id)).collect(),
            })
            .collect()
    }

    pub fn head(&self, name: &str) -> Option<HeadView> {
        self.heads().into_iter().find(|h| h.name == name)
    }

    fn mode_info(&self, id: u32) -> Option<ModeInfo> {
        let mode = self.app.modes.get(&id)?;
        Some(ModeInfo {
            width: mode.width?,
            height: mode.height?,
            refresh_mhz: mode.refresh_mhz.unwrap_or(0),
            preferred: mode.preferred,
            current: mode.current,
        })
    }

    /// Wendet eine vollstaendige Konfiguration an: `bases` liefert die aktuellen Werte
    /// (aus IPC), `changes` die gewuenschten Aenderungen. Heads ohne Eintrag in `bases`
    /// werden mit dem Stand aus dem Protokoll geschickt.
    pub fn apply(
        &mut self,
        bases: &HashMap<String, HeadBase>,
        changes: &HashMap<String, HeadChange>,
    ) -> Result<Status, String> {
        let manager = self
            .app
            .manager
            .clone()
            .ok_or_else(|| "kein zwlr_output_manager_v1".to_string())?;
        let serial = self
            .app
            .serial
            .ok_or_else(|| "kein serial vom Manager".to_string())?;
        let config = manager.create_configuration(serial, &self.qh, ());
        let bound = self.app.bound_version;

        for id in self.app.head_order.clone() {
            let Some(head) = self.app.heads.get(&id) else {
                continue;
            };
            if head.finished {
                continue;
            }
            let view = self
                .heads()
                .into_iter()
                .find(|v| v.name == head.name)
                .ok_or_else(|| format!("Head {} nicht lesbar", head.name))?;
            let change = changes.get(&head.name).cloned().unwrap_or_default();
            let base = bases.get(&head.name).cloned().unwrap_or(HeadBase {
                enabled: view.enabled,
                position: view.position,
                transform: view.transform,
                scale: view.scale,
                vrr: view.vrr,
            });
            let enabled = change.enabled.unwrap_or(base.enabled);
            if !enabled {
                config.disable_head(&head.proxy);
                continue;
            }
            let cfg = config.enable_head(&head.proxy, &self.qh, ());

            match &change.mode {
                Some(sel) => {
                    let mode = resolve_mode(&view, sel)?;
                    match view.modes.iter().position(|m| *m == mode) {
                        Some(index) => {
                            let mode_id = head.modes[index];
                            let proxy = self
                                .app
                                .modes
                                .get(&mode_id)
                                .and_then(|m| m.proxy.clone())
                                .ok_or_else(|| format!("{}: Modus-Objekt fehlt", head.name))?;
                            cfg.set_mode(&proxy);
                        }
                        None => cfg.set_custom_mode(mode.width, mode.height, mode.refresh_mhz),
                    }
                }
                None => match head.current_mode.and_then(|id| {
                    self.app.modes.get(&id).and_then(|m| m.proxy.clone())
                }) {
                    Some(proxy) => cfg.set_mode(&proxy),
                    None => {
                        // Head war ausgeschaltet und wird eingeschaltet: bevorzugten Modus
                        // nehmen, sonst meldet Hyprland nichts.
                        let mode = resolve_mode(&view, &ModeSel::Preferred)?;
                        cfg.set_custom_mode(mode.width, mode.height, mode.refresh_mhz);
                    }
                },
            }

            let position = change.position.unwrap_or(base.position);
            cfg.set_position(position.0, position.1);
            cfg.set_transform(transform_from_u32(change.transform.unwrap_or(base.transform)));
            cfg.set_scale(change.scale.unwrap_or(base.scale));
            if bound >= 4 {
                let vrr = change.vrr.unwrap_or(base.vrr);
                cfg.set_adaptive_sync(adaptive_from_u32(u32::from(vrr)));
            }
        }

        self.app.status = None;
        config.apply();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            self.queue
                .roundtrip(&mut self.app)
                .map_err(|e| format!("Wayland: {e}"))?;
            if let Some(status) = self.app.status {
                config.destroy();
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        config.destroy();
        Err("Hyprland hat weder succeeded noch failed noch cancelled geschickt".to_string())
    }

}
