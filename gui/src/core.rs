//! Zustand der GUI ohne GTK: hält den D-Bus-Client und den zuletzt gelesenen Stand.
//! Die Widgets rufen nur diese Methoden auf — dadurch ist derselbe Pfad testbar.

use anyhow::Result;
use zbus::zvariant::OwnedValue;

use crate::dbus::{Client, Status};
use crate::model::{format_position, Output};

pub struct Controller {
    client: Client,
    pub outputs: Vec<Output>,
    pub status: Option<Status>,
    /// Die Workspaces je Rolle (nur lesend, Scope b).
    pub workspaces: Vec<crate::model::Group>,
}

impl Controller {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            outputs: Vec::new(),
            status: None,
            workspaces: Vec::new(),
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn refresh(&mut self) -> Result<()> {
        self.outputs = self.client.list_outputs()?;
        self.status = Some(self.client.status()?);
        // Nur lesend (Scope b): die Workspace-Liste ist Anzeige, kein Editierpfad.
        self.workspaces = self.client.list_workspaces().unwrap_or_default();
        Ok(())
    }

    pub fn output(&self, name: &str) -> Option<&Output> {
        self.outputs.iter().find(|o| o.name == name)
    }

    pub fn set_fields(&self, name: &str, fields: &[(&str, OwnedValue)]) -> Result<()> {
        self.client.set_output(
            name,
            fields
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        )
    }

    /// Position eines Ausgangs setzen (Drag & Drop im Canvas).
    pub fn set_position(&self, name: &str, x: i32, y: i32) -> Result<()> {
        self.set_fields(
            name,
            &[(
                "position",
                OwnedValue::from(zbus::zvariant::Str::from(format_position(x, y))),
            )],
        )
    }

    pub fn apply(&self) -> Result<()> {
        self.client.apply()
    }

    pub fn reload(&self) -> Result<()> {
        self.client.reload()
    }

    pub fn set_lid(&self, policy: &str, only_without_external: bool) -> Result<()> {
        self.client.set_lid_policy(policy, only_without_external)
    }
}
