use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::blocking::proxy::SignalIterator;
use zbus::blocking::Proxy;

use crate::backend::{Output, OutputPatch, Status, WorkspaceGroup};
use crate::error::Error;
use crate::wire::{self, Dict};
use crate::{BUS_NAME, INTERFACE_NAME, OBJECT_PATH, SIGNAL_CONFIG_CHANGED, SIGNAL_OUTPUTS_CHANGED};

/// Client für `org.hyprland.SmartMonitors1` — alles, was GUI und Noctalia brauchen.
#[derive(Clone)]
pub struct Client {
    proxy: Proxy<'static>,
}

impl Client {
    pub fn session() -> Result<Client, Error> {
        Self::connect(Builder::session()?.build()?)
    }

    /// Verbindung zu einem Bus unter `address` — für Tests gegen einen privaten Bus.
    pub fn at(address: &str) -> Result<Client, Error> {
        Self::connect(Builder::address(address)?.build()?)
    }

    fn connect(conn: Connection) -> Result<Client, Error> {
        let proxy = Proxy::new_owned(conn, BUS_NAME, OBJECT_PATH, INTERFACE_NAME)?;
        Ok(Client { proxy })
    }

    pub fn list_outputs(&self) -> Result<Vec<Output>, Error> {
        let raw: Vec<Dict> = self.proxy.call("ListOutputs", &())?;
        raw.iter().map(wire::dict_to_output).collect()
    }

    pub fn get_output(&self, name: &str) -> Result<Output, Error> {
        let raw: Dict = self.proxy.call("GetOutput", &(name,))?;
        wire::dict_to_output(&raw)
    }

    /// Setzt die angegebenen Felder einmalig; die Config bleibt unverändert.
    pub fn set_output(&self, name: &str, patch: &OutputPatch) -> Result<(), Error> {
        let fields = wire::patch_to_dict(patch);
        Ok(self.proxy.call("SetOutput", &(name, fields))?)
    }

    /// `true`, wenn der Daemon etwas angewendet hat.
    pub fn apply(&self) -> Result<bool, Error> {
        Ok(self.proxy.call("Apply", &())?)
    }

    /// Nimmt den letzten Schnappschuss zurück; die Zeilen nennen, was zurückgenommen wurde.
    pub fn undo(&self) -> Result<Vec<String>, Error> {
        Ok(self.proxy.call("Undo", &())?)
    }

    /// `true`, wenn der Daemon nach dem Neuladen etwas angewendet hat.
    pub fn reload(&self) -> Result<bool, Error> {
        Ok(self.proxy.call("Reload", &())?)
    }

    pub fn set_lid_policy(&self, policy: &str, only_without_external: bool) -> Result<(), Error> {
        Ok(self
            .proxy
            .call("SetLidPolicy", &(policy, only_without_external))?)
    }

    pub fn status(&self) -> Result<Status, Error> {
        let raw: Dict = self.proxy.call("GetStatus", &())?;
        wire::dict_to_status(&raw)
    }

    // Workspace-Steuerung — dieselben Methoden wie der Server.

    pub fn list_workspaces(&self) -> Result<Vec<WorkspaceGroup>, Error> {
        let raw: Dict = self.proxy.call("ListWorkspaces", &())?;
        wire::dict_to_workspaces(&raw)
    }

    pub fn focus_workspace(&self, address: &str) -> Result<bool, Error> {
        Ok(self.proxy.call("FocusWorkspace", &(address,))?)
    }

    pub fn move_workspace(&self, address: &str, monitor: &str) -> Result<bool, Error> {
        Ok(self.proxy.call("MoveWorkspace", &(address, monitor))?)
    }

    pub fn toggle_special_workspace(&self) -> Result<bool, Error> {
        Ok(self.proxy.call("ToggleSpecialWorkspace", &())?)
    }

    pub fn rename_workspace(&self, address: &str, name: &str) -> Result<bool, Error> {
        Ok(self.proxy.call("RenameWorkspace", &(address, name))?)
    }

    pub fn set_role(&self, output: &str, role: &str) -> Result<bool, Error> {
        Ok(self.proxy.call("SetRole", &(output, role))?)
    }

    /// Blockierender Strom von `OutputsChanged`-Signalen; für die GUI in einen Thread legen.
    pub fn outputs_changed(&self) -> zbus::Result<SignalIterator<'static>> {
        self.proxy.receive_signal(SIGNAL_OUTPUTS_CHANGED)
    }

    /// Blockierender Strom von `ConfigChanged`-Signalen.
    pub fn config_changed(&self) -> zbus::Result<SignalIterator<'static>> {
        self.proxy.receive_signal(SIGNAL_CONFIG_CHANGED)
    }
}
