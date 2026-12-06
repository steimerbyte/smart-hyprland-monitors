//! Übersetzung zwischen den Rust-Typen und den `a{sv}`-Wörterbüchern der Schnittstelle.
//!
//! Die Sollwerte liegen flach im Wörterbuch des Ausgangs, die Istwerte unter `current`.

use std::collections::HashMap;

use zbus::zvariant::{OwnedValue, Str, Value};

use crate::backend::{Output, OutputPatch, OutputState, Status};
use crate::error::Error;

pub(crate) type Dict = HashMap<String, OwnedValue>;

pub(crate) fn state_to_dict(state: &OutputState) -> Dict {
    let mut dict = Dict::new();
    dict.insert("enabled".into(), OwnedValue::from(state.enabled));
    dict.insert("mode".into(), sv(&state.mode));
    dict.insert("refresh".into(), OwnedValue::from(state.refresh));
    dict.insert("position".into(), sv(&state.position));
    dict.insert("scale".into(), OwnedValue::from(state.scale));
    dict.insert("transform".into(), sv(&state.transform));
    dict.insert("vrr".into(), OwnedValue::from(state.vrr));
    dict
}

pub(crate) fn output_to_dict(output: &Output) -> Dict {
    let mut dict = state_to_dict(&output.desired);
    dict.insert("name".into(), sv(&output.name));
    dict.insert("description".into(), sv(&output.description));
    dict.insert("make".into(), sv(&output.make));
    dict.insert("model".into(), sv(&output.model));
    dict.insert("serial".into(), sv(&output.serial));
    dict.insert("current".into(), OwnedValue::from(state_to_dict(&output.current)));
    dict
}

pub(crate) fn status_to_dict(status: &Status) -> Dict {
    let mut dict = Dict::new();
    dict.insert("manager".into(), sv(&status.manager));
    dict.insert("otherManager".into(), OwnedValue::from(status.other_manager));
    dict.insert("version".into(), sv(&status.version));
    dict.insert("lidPolicy".into(), sv(&status.lid_policy));
    dict.insert(
        "lidOnlyWithoutExternal".into(),
        OwnedValue::from(status.lid_only_without_external),
    );
    dict.insert(
        "workspacesEnabled".into(),
        OwnedValue::from(status.workspaces_enabled),
    );
    dict
}

/// `ListWorkspaces`: Rolle -> `{output, workspaces: [ {address, label, active, occupied, windows} ]}`.
///
/// Die Reihenfolge bleibt erhalten (Blocker g): das Drahtformat ist ein `Dict`, aber
/// `Dict` ist ein `HashMap` — die Anzeigereihenfolge (`main`, `left`, `right`, …)
/// geht beim Umbauen verloren. Darum traegt jede Gruppe ein `order`-Feld (die
/// Position in der Anzeige), und `dict_to_workspaces` sortiert danach.
pub(crate) fn workspaces_to_dict(
    groups: &[crate::backend::WorkspaceGroup],
) -> Result<Dict, Error> {
    let mut dict = Dict::new();
    for (index, group) in groups.iter().enumerate() {
        let workspaces: Vec<Value<'_>> = group
            .workspaces
            .iter()
            .map(|entry| {
                let mut item = Dict::new();
                item.insert("address".into(), sv(&entry.address));
                item.insert("label".into(), sv(&entry.label));
                item.insert("active".into(), OwnedValue::from(entry.active));
                item.insert("occupied".into(), OwnedValue::from(entry.occupied));
                item.insert("windows".into(), OwnedValue::from(entry.windows));
                Value::from(OwnedValue::from(item))
            })
            .collect();
        let array = zbus::zvariant::Array::from(workspaces);
        let array = OwnedValue::try_from(Value::Array(array))
            .map_err(|e| Error::Failed(format!("workspaces: {e}")))?;
        let mut entry = Dict::new();
        entry.insert("output".into(), sv(&group.output));
        entry.insert("order".into(), OwnedValue::from(index as u32));
        entry.insert("workspaces".into(), array);
        dict.insert(group.role.clone(), OwnedValue::from(entry));
    }
    Ok(dict)
}

pub(crate) fn dict_to_state(dict: &Dict) -> Result<OutputState, Error> {
    Ok(OutputState {
        enabled: as_bool("enabled", field(dict, "enabled")?)?,
        mode: as_string("mode", field(dict, "mode")?)?,
        refresh: as_f64("refresh", field(dict, "refresh")?)?,
        position: as_string("position", field(dict, "position")?)?,
        scale: as_f64("scale", field(dict, "scale")?)?,
        transform: as_string("transform", field(dict, "transform")?)?,
        vrr: as_bool("vrr", field(dict, "vrr")?)?,
    })
}

pub(crate) fn dict_to_output(dict: &Dict) -> Result<Output, Error> {
    Ok(Output {
        name: as_string("name", field(dict, "name")?)?,
        description: as_string("description", field(dict, "description")?)?,
        make: as_string("make", field(dict, "make")?)?,
        model: as_string("model", field(dict, "model")?)?,
        serial: as_string("serial", field(dict, "serial")?)?,
        desired: dict_to_state(dict)?,
        current: dict_to_state(&as_dict("current", field(dict, "current")?)?)?,
    })
}

pub(crate) fn dict_to_status(dict: &Dict) -> Result<Status, Error> {
    // `workspacesEnabled` ist optional (Blocker h): ein 0.5.0-Daemon kennt das Feld
    // nicht. Fehlt es, gilt die Steuerung als aus — die CLI faellt dann nicht auf den
    // direkten wlr-Pfad zurueck, sondern fragt den Daemon.
    Ok(Status {
        manager: as_string("manager", field(dict, "manager")?)?,
        other_manager: as_bool("otherManager", field(dict, "otherManager")?)?,
        version: as_string("version", field(dict, "version")?)?,
        lid_policy: as_string("lidPolicy", field(dict, "lidPolicy")?)?,
        lid_only_without_external: as_bool(
            "lidOnlyWithoutExternal",
            field(dict, "lidOnlyWithoutExternal")?,
        )?,
        workspaces_enabled: field(dict, "workspacesEnabled")
            .ok()
            .and_then(|v| as_bool("workspacesEnabled", v).ok())
            .unwrap_or(false),
    })
}

/// `ListWorkspaces`: das Top-Level-Wörterbuch (Rolle -> Gruppe) lesen.
///
/// Die Gruppen werden nach ihrem `order`-Feld sortiert — so bleibt die
/// Anzeigereihenfolge (main/left/right/…/internal) auch über den Draht erhalten.
pub(crate) fn dict_to_workspaces(dict: &Dict) -> Result<Vec<crate::backend::WorkspaceGroup>, Error> {
    let mut groups = Vec::new();
    for (role, value) in dict {
        let group = as_dict("group", value)?;
        let output = as_string("output", field(&group, "output")?)?;
        let order = field(&group, "order")
            .ok()
            .and_then(|v| as_u32("order", v).ok())
            .unwrap_or(u32::MAX);
        let list = as_array("workspaces", field(&group, "workspaces")?)?;
        let mut workspaces = Vec::new();
        for item in &list {
            let entry = as_dict("workspace", item)?;
            workspaces.push(crate::backend::WorkspaceEntry {
                address: as_string("address", field(&entry, "address")?)?,
                label: as_string("label", field(&entry, "label")?)?,
                active: as_bool("active", field(&entry, "active")?)?,
                occupied: as_bool("occupied", field(&entry, "occupied")?)?,
                windows: as_u32("windows", field(&entry, "windows")?)?,
            });
        }
        groups.push((order, crate::backend::WorkspaceGroup {
            role: role.clone(),
            output,
            workspaces,
        }));
    }
    groups.sort_by_key(|(order, _)| *order);
    Ok(groups.into_iter().map(|(_, group)| group).collect())
}

/// `SetOutput`: unbekannte Felder und falsche Typen sind `InvalidArgs`.
pub(crate) fn parse_patch(fields: &Dict) -> Result<OutputPatch, Error> {
    let mut patch = OutputPatch::default();
    for (key, value) in fields {
        match key.as_str() {
            "enabled" => patch.enabled = Some(as_bool(key, value)?),
            "mode" => patch.mode = Some(as_string(key, value)?),
            "refresh" => patch.refresh = Some(as_f64(key, value)?),
            "position" => patch.position = Some(as_string(key, value)?),
            "scale" => patch.scale = Some(as_f64(key, value)?),
            "transform" => patch.transform = Some(as_string(key, value)?),
            "vrr" => patch.vrr = Some(as_bool(key, value)?),
            other => {
                return Err(Error::InvalidArgs(format!("unknown field '{other}'")));
            }
        }
    }
    Ok(patch)
}

pub(crate) fn patch_to_dict(patch: &OutputPatch) -> Dict {
    let mut dict = Dict::new();
    if let Some(v) = patch.enabled {
        dict.insert("enabled".into(), OwnedValue::from(v));
    }
    if let Some(v) = &patch.mode {
        dict.insert("mode".into(), sv(v));
    }
    if let Some(v) = patch.refresh {
        dict.insert("refresh".into(), OwnedValue::from(v));
    }
    if let Some(v) = &patch.position {
        dict.insert("position".into(), sv(v));
    }
    if let Some(v) = patch.scale {
        dict.insert("scale".into(), OwnedValue::from(v));
    }
    if let Some(v) = &patch.transform {
        dict.insert("transform".into(), sv(v));
    }
    if let Some(v) = patch.vrr {
        dict.insert("vrr".into(), OwnedValue::from(v));
    }
    dict
}

fn field<'a>(dict: &'a Dict, key: &str) -> Result<&'a OwnedValue, Error> {
    dict.get(key)
        .ok_or_else(|| Error::Failed(format!("field '{key}' is missing")))
}

fn sv(s: &str) -> OwnedValue {
    OwnedValue::from(Str::from(s))
}

fn wrong_type(key: &str, value: &Value<'_>) -> Error {
    Error::InvalidArgs(format!(
        "field '{key}' has type {}, expected another one",
        value.value_signature()
    ))
}

/// Werte in `a{sv}` kommen je nach Client als Variante (`v`) oder direkt — beides lesen wir.
fn inner<'a, 'v>(mut value: &'a Value<'v>) -> &'a Value<'v> {
    while let Value::Value(v) = value {
        value = v;
    }
    value
}

fn as_bool(key: &str, value: &OwnedValue) -> Result<bool, Error> {
    match inner(value) {
        Value::Bool(v) => Ok(*v),
        other => Err(wrong_type(key, other)),
    }
}

fn as_string(key: &str, value: &OwnedValue) -> Result<String, Error> {
    match inner(value) {
        Value::Str(v) => Ok(v.to_string()),
        other => Err(wrong_type(key, other)),
    }
}

/// Zahlen nimmt die Schnittstelle als `f64`; Integer akzeptieren wir, weil Clients
/// `60` statt `60.0` schicken.
fn as_f64(key: &str, value: &OwnedValue) -> Result<f64, Error> {
    match inner(value) {
        Value::F64(v) => Ok(*v),
        Value::U8(v) => Ok(*v as f64),
        Value::U16(v) => Ok(*v as f64),
        Value::U32(v) => Ok(*v as f64),
        Value::U64(v) => Ok(*v as f64),
        Value::I16(v) => Ok(*v as f64),
        Value::I32(v) => Ok(*v as f64),
        Value::I64(v) => Ok(*v as f64),
        other => Err(wrong_type(key, other)),
    }
}

fn as_dict(key: &str, value: &OwnedValue) -> Result<Dict, Error> {
    let Value::Dict(dict) = inner(value) else {
        return Err(wrong_type(key, value));
    };
    dict.iter()
        .map(|(k, v)| match k {
            Value::Str(k) => OwnedValue::try_from(v.clone())
                .map(|v| (k.to_string(), v))
                .map_err(|e| Error::Failed(format!("field '{key}': {e}"))),
            other => Err(wrong_type(key, other)),
        })
        .collect()
}

fn as_array(key: &str, value: &OwnedValue) -> Result<Vec<OwnedValue>, Error> {
    let Value::Array(array) = inner(value) else {
        return Err(wrong_type(key, value));
    };
    array
        .inner()
        .iter()
        .map(|element| {
            OwnedValue::try_from(element.clone()).map_err(|e| Error::Failed(format!("{key}: {e}")))
        })
        .collect()
}

fn as_u32(key: &str, value: &OwnedValue) -> Result<u32, Error> {
    Ok(as_f64(key, value)? as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocker h: `workspacesEnabled` ist optional. Ein 0.5.0-Daemon sendet das Feld
    /// nicht — der Decoder liefert `false`, statt den Aufruf scheitern zu lassen.
    #[test]
    fn workspaces_enabled_is_optional() {
        let dict = Dict::from([
            ("manager".into(), OwnedValue::from(Str::from("shmd"))),
            ("otherManager".into(), OwnedValue::from(false)),
            ("version".into(), OwnedValue::from(Str::from("0.6.0"))),
            ("lidPolicy".into(), OwnedValue::from(Str::from("suspend"))),
            ("lidOnlyWithoutExternal".into(), OwnedValue::from(true)),
        ]);
        let status = dict_to_status(&dict).expect("dekodiert ohne workspacesEnabled");
        assert!(!status.workspaces_enabled);
    }
}
