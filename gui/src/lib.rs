//! Datenmodell, Layout, D-Bus-Client und Controller der GUI.
//!
//! Der GTK-Teil lebt in `main.rs`; alles hier ist ohne Display testbar.

pub mod core;
pub mod dbus;
pub mod layout;
pub mod model;
pub mod worker;
