//! `shm-gui` — Fenster für Smart Hyprland Monitors.
//!
//! Spricht ausschließlich D-Bus mit `org.hyprland.SmartMonitors1`; Config und
//! wlr-output-management kennt diese Anwendung nicht. Alle D-Bus-Aufrufe laufen im
//! Worker-Thread (`shm_gui::worker`), nie im GTK-Hauptthread.

mod ui;

fn main() -> gtk4::glib::ExitCode {
    ui::run()
}
