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
    dict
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
    Ok(Status {
        manager: as_string("manager", field(dict, "manager")?)?,
        other_manager: as_bool("otherManager", field(dict, "otherManager")?)?,
        version: as_string("version", field(dict, "version")?)?,
        lid_policy: as_string("lidPolicy", field(dict, "lidPolicy")?)?,
        lid_only_without_external: as_bool(
            "lidOnlyWithoutExternal",
            field(dict, "lidOnlyWithoutExternal")?,
        )?,
    })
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
