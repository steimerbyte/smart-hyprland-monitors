//! D-Bus-Client für `org.hyprland.SmartMonitors1` — bewusst ohne das Crate `dbus/`,
//! damit die GUI unabhängig davon baut.

use std::collections::HashMap;

use anyhow::{Context, Result};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedValue;

use crate::model::Output;

pub const DEST: &str = "org.hyprland.SmartMonitors1";
pub const PATH: &str = "/org/hyprland/SmartMonitors1";
pub const IFACE: &str = "org.hyprland.SmartMonitors1";

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub manager: String,
    pub other_manager: bool,
    pub version: String,
    pub lid_policy: String,
    pub lid_only_without_external: bool,
    /// Ist die Workspace-Steuerung im Daemon aktiv?
    pub workspaces_enabled: bool,
}

#[derive(Clone)]
pub struct Client {
    conn: Connection,
    proxy: Proxy<'static>,
}

impl Client {
    pub fn session() -> Result<Self> {
        Self::with_connection(Connection::session().context("Session-Bus nicht erreichbar")?)
    }

    /// Verbindung zu einem Bus unter `address` — für Tests gegen einen privaten Bus.
    pub fn at(address: &str) -> Result<Self> {
        let conn = zbus::blocking::connection::Builder::address(address)?
            .build()
            .context("privater Bus nicht erreichbar")?;
        Self::with_connection(conn)
    }

    pub fn with_connection(conn: Connection) -> Result<Self> {
        let proxy = Proxy::new_owned(conn.clone(), DEST, PATH, IFACE)
            .context("shmd antwortet nicht auf org.hyprland.SmartMonitors1")?;
        Ok(Self { conn, proxy })
    }

    pub fn list_outputs(&self) -> Result<Vec<Output>> {
        let raw: Vec<HashMap<String, OwnedValue>> =
            self.proxy.call("ListOutputs", &()).context("ListOutputs")?;
        Ok(raw.iter().map(Output::from_map).collect())
    }

    pub fn get_output(&self, name: &str) -> Result<Output> {
        let raw: HashMap<String, OwnedValue> =
            self.proxy.call("GetOutput", &(name,)).context("GetOutput")?;
        Ok(Output::from_map(&raw))
    }

    pub fn set_output(&self, name: &str, fields: HashMap<String, OwnedValue>) -> Result<()> {
        self.proxy.call("SetOutput", &(name, fields)).context("SetOutput")
    }

    pub fn apply(&self) -> Result<()> {
        self.proxy.call::<_, _, bool>("Apply", &()).context("Apply").map(|_| ())
    }

    pub fn reload(&self) -> Result<()> {
        self.proxy.call::<_, _, bool>("Reload", &()).context("Reload").map(|_| ())
    }

    pub fn set_lid_policy(&self, policy: &str, only_without_external: bool) -> Result<()> {
        self.proxy
            .call("SetLidPolicy", &(policy, only_without_external))
            .context("SetLidPolicy")
    }

    /// `ListWorkspaces` — die Workspaces je Rolle (nur lesend, Scope b).
    pub fn list_workspaces(&self) -> Result<Vec<crate::model::Group>> {
        let raw: HashMap<String, OwnedValue> =
            self.proxy.call("ListWorkspaces", &()).context("ListWorkspaces")?;
        crate::model::groups_from_dict(&raw).map_err(anyhow::Error::msg)
    }

    pub fn status(&self) -> Result<Status> {
        let raw: HashMap<String, OwnedValue> =
            self.proxy.call("GetStatus", &()).context("GetStatus")?;
        let s = |k: &str| match raw.get(k).map(|v| zbus::zvariant::Value::from(v.clone())) {
            Some(zbus::zvariant::Value::Str(s)) => s.to_string(),
            _ => String::new(),
        };
        let b = |k: &str| {
            matches!(
                raw.get(k).map(|v| zbus::zvariant::Value::from(v.clone())),
                Some(zbus::zvariant::Value::Bool(true))
            )
        };
        // Blocker h: `workspacesEnabled` ist optional — ein 0.5.0-Daemon kennt das
        // Feld nicht. Fehlt es, gilt die Steuerung als aus.
        Ok(Status {
            manager: s("manager"),
            version: s("version"),
            lid_policy: s("lidPolicy"),
            lid_only_without_external: b("lidOnlyWithoutExternal"),
            workspaces_enabled: b("workspacesEnabled"),
            other_manager: matches!(
                raw.get("otherManager").map(|v| zbus::zvariant::Value::from(v.clone())),
                Some(zbus::zvariant::Value::Bool(true))
            ),
        })
    }

    /// Ein Thread je Signal; jede Änderung landet als `()` in `tx`.
    pub fn watch(&self, tx: async_channel::Sender<()>) {
        for signal in ["OutputsChanged", "ConfigChanged"] {
            let conn = self.conn.clone();
            let tx = tx.clone();
            std::thread::spawn(move || {
                let Ok(proxy) = Proxy::new_owned(conn, DEST, PATH, IFACE) else {
                    return;
                };
                let Ok(mut events) = proxy.receive_signal(signal) else {
                    return;
                };
                while events.next().is_some() && tx.send_blocking(()).is_ok() {}
            });
        }
    }
}
