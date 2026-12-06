//! Smart Hyprland Monitors — Daemon-Kern (M1).
//!
//! `shm` ist die CLI (`status`, `apply`, `set`, `daemon`), `shmd` startet den Daemon,
//! `shm-spike` ist der M0-Spike auf derselben Bibliothek.

pub mod cli;
pub mod config;
pub mod config_edit;
pub mod daemon;
pub mod engine;
pub mod hypr;
pub mod roles;
pub mod service;
pub mod state;
pub mod workspaces;
pub mod wlr;
