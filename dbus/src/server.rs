use std::sync::Arc;

use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;

use crate::backend::Backend;
use crate::error::Error;
use crate::wire::{self, Dict};
use crate::{BUS_NAME, INTERFACE_NAME, OBJECT_PATH, SIGNAL_CONFIG_CHANGED, SIGNAL_OUTPUTS_CHANGED};

struct Service {
    backend: Arc<dyn Backend>,
}

#[zbus::interface(name = "org.hyprland.SmartMonitors1")]
impl Service {
    fn list_outputs(&self) -> Result<Vec<Dict>, Error> {
        Ok(self
            .backend
            .list_outputs()?
            .iter()
            .map(wire::output_to_dict)
            .collect())
    }

    fn get_output(&self, name: &str) -> Result<Dict, Error> {
        Ok(wire::output_to_dict(&self.backend.get_output(name)?))
    }

    async fn set_output(
        &self,
        name: &str,
        fields: Dict,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<(), Error> {
        self.backend.set_output(name, wire::parse_patch(&fields)?)?;
        emit(conn, SIGNAL_OUTPUTS_CHANGED).await?;
        Ok(())
    }

    async fn apply(&self, #[zbus(connection)] conn: &zbus::Connection) -> Result<bool, Error> {
        let applied = self.backend.apply()?;
        emit(conn, SIGNAL_OUTPUTS_CHANGED).await?;
        Ok(applied)
    }

    async fn undo(&self, #[zbus(connection)] conn: &zbus::Connection) -> Result<Vec<String>, Error> {
        let restored = self.backend.undo()?;
        emit(conn, SIGNAL_OUTPUTS_CHANGED).await?;
        Ok(restored)
    }

    async fn reload(&self, #[zbus(connection)] conn: &zbus::Connection) -> Result<bool, Error> {
        let applied = self.backend.reload()?;
        emit(conn, SIGNAL_CONFIG_CHANGED).await?;
        Ok(applied)
    }

    async fn set_lid_policy(
        &self,
        policy: &str,
        only_without_external: bool,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<(), Error> {
        self.backend
            .set_lid_policy(policy, only_without_external)?;
        emit(conn, SIGNAL_CONFIG_CHANGED).await?;
        Ok(())
    }

    fn get_status(&self) -> Result<Dict, Error> {
        Ok(wire::status_to_dict(&self.backend.status()))
    }

    // Workspace-Steuerung — alle hinter `workspaces.enabled`; ohne den Schalter
    // antworten sie mit `Error::NotEnabled`.

    fn list_workspaces(&self) -> Result<Dict, Error> {
        check_enabled(&self.backend)?;
        wire::workspaces_to_dict(&self.backend.list_workspaces()?)
    }

    async fn focus_workspace(
        &self,
        address: &str,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<bool, Error> {
        check_enabled(&self.backend)?;
        let done = self.backend.focus_workspace(address)?;
        emit(conn, SIGNAL_OUTPUTS_CHANGED).await?;
        Ok(done)
    }

    async fn move_workspace(
        &self,
        address: &str,
        monitor: &str,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<bool, Error> {
        check_enabled(&self.backend)?;
        let done = self.backend.move_workspace(address, monitor)?;
        emit(conn, SIGNAL_OUTPUTS_CHANGED).await?;
        Ok(done)
    }

    async fn toggle_special_workspace(&self, #[zbus(connection)] conn: &zbus::Connection) -> Result<bool, Error> {
        check_enabled(&self.backend)?;
        let done = self.backend.toggle_special_workspace()?;
        emit(conn, SIGNAL_OUTPUTS_CHANGED).await?;
        Ok(done)
    }

    async fn rename_workspace(
        &self,
        address: &str,
        name: &str,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<bool, Error> {
        check_enabled(&self.backend)?;
        let done = self.backend.rename_workspace(address, name)?;
        emit(conn, SIGNAL_OUTPUTS_CHANGED).await?;
        Ok(done)
    }

    async fn set_role(
        &self,
        output: &str,
        role: &str,
        #[zbus(connection)] conn: &zbus::Connection,
    ) -> Result<bool, Error> {
        check_enabled(&self.backend)?;
        let done = self.backend.set_role(output, role)?;
        emit(conn, SIGNAL_CONFIG_CHANGED).await?;
        Ok(done)
    }

    #[zbus(signal)]
    async fn outputs_changed(emitter: &zbus::object_server::SignalEmitter<'_>)
    -> zbus::Result<()>;

    #[zbus(signal)]
    async fn config_changed(emitter: &zbus::object_server::SignalEmitter<'_>)
    -> zbus::Result<()>;
}

async fn emit(conn: &zbus::Connection, signal: &str) -> zbus::Result<()> {
    conn.emit_signal(None::<&str>, OBJECT_PATH, INTERFACE_NAME, signal, &())
        .await
}

/// Gate fuer die Workspace-Steuerung — **freie Funktion**, nicht Methode im
/// `#[zbus::interface]`-Impl (Blocker f: zbus exportiert sonst jede Methode als
/// D-Bus-`CheckEnabled`). Ohne `workspaces.enabled` antworten alle Workspace-Methoden
/// mit `Error::NotEnabled`.
fn check_enabled(backend: &Arc<dyn crate::backend::Backend>) -> Result<(), Error> {
    if backend.status().workspaces_enabled {
        Ok(())
    } else {
        Err(Error::NotEnabled(crate::WORKSPACES_DISABLED.to_string()))
    }
}

/// Der registrierte Dienst. Lebt, solange der Daemon ihn braucht; `Drop` räumt ihn ab.
pub struct Server {
    conn: Connection,
}

impl Server {
    /// Nach einer vom Daemon selbst erkannten oder angewandten Änderung.
    pub fn emit_outputs_changed(&self) -> zbus::Result<()> {
        self.conn.emit_signal(
            None::<&str>,
            OBJECT_PATH,
            INTERFACE_NAME,
            SIGNAL_OUTPUTS_CHANGED,
            &(),
        )
    }

    /// Nach einer vom Daemon selbst ausgelösten Config-Änderung.
    pub fn emit_config_changed(&self) -> zbus::Result<()> {
        self.conn.emit_signal(
            None::<&str>,
            OBJECT_PATH,
            INTERFACE_NAME,
            SIGNAL_CONFIG_CHANGED,
            &(),
        )
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// Registriert die Schnittstelle auf dem Session-Bus.
pub fn serve(backend: Arc<dyn Backend>) -> zbus::Result<Server> {
    register(Builder::session()?, backend)
}

/// Wie [`serve`], aber auf dem Bus unter `address` — für Tests gegen einen privaten Bus.
pub fn serve_on(backend: Arc<dyn Backend>, address: &str) -> zbus::Result<Server> {
    register(Builder::address(address)?, backend)
}

fn register(builder: Builder, backend: Arc<dyn Backend>) -> zbus::Result<Server> {
    let conn = builder
        .name(BUS_NAME)?
        .serve_at(OBJECT_PATH, Service { backend })?
        .build()?;
    Ok(Server { conn })
}
