//! `org.hyprland.SmartMonitors1` — D-Bus-Schnittstelle von Smart Hyprland Monitors.
//!
//! Der Server kennt keine Ausgangslogik: er reicht alles an [`Backend`] weiter.
//! Siehe `CONTRACT.md` im Projektordner.

mod backend;
mod client;
mod error;
mod server;
mod wire;

pub use backend::{Backend, Output, OutputPatch, OutputState, Status, WorkspaceEntry, WorkspaceGroup};
pub use client::Client;
pub use error::{Error, WORKSPACES_DISABLED};
pub use server::{Server, serve, serve_on};

pub const BUS_NAME: &str = "org.hyprland.SmartMonitors1";
pub const OBJECT_PATH: &str = "/org/hyprland/SmartMonitors1";
pub const INTERFACE_NAME: &str = "org.hyprland.SmartMonitors1";

pub const SIGNAL_OUTPUTS_CHANGED: &str = "OutputsChanged";
pub const SIGNAL_CONFIG_CHANGED: &str = "ConfigChanged";
