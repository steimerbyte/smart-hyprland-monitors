//! Datenmodell für `ListOutputs`/`GetOutput` — Sollwert (Config) und Istwert (`current`).

use std::collections::HashMap;

use zbus::zvariant::{Dict, OwnedValue, Value};

/// Die acht Transformationswerte des Vertrags.
pub const TRANSFORMS: [&str; 8] = [
    "normal",
    "90",
    "180",
    "270",
    "flipped",
    "flipped-90",
    "flipped-180",
    "flipped-270",
];

/// Ein Feld-Satz: entweder der Sollwert aus der Config oder der Istwert des Compositors.
/// `None` heißt „nicht anfassen" (Vertrag: fehlende Felder werden nicht gesetzt).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fields {
    pub enabled: Option<bool>,
    pub mode: Option<String>,
    pub refresh: Option<f64>,
    pub position: Option<(i32, i32)>,
    pub scale: Option<f64>,
    pub transform: Option<String>,
    pub vrr: Option<bool>,
}

impl Fields {
    pub fn from_map(m: &HashMap<String, OwnedValue>) -> Self {
        Self {
            enabled: val(m, "enabled").and_then(as_bool),
            mode: val(m, "mode").and_then(as_str),
            refresh: val(m, "refresh").and_then(as_f64),
            position: val(m, "position").and_then(as_position),
            scale: val(m, "scale").and_then(as_f64),
            transform: val(m, "transform").and_then(as_str),
            vrr: val(m, "vrr").and_then(as_bool),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Output {
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// Sollwert (aus der Config).
    pub target: Fields,
    /// Istwert (`current`).
    pub current: Option<Fields>,
    /// Istwert als Text, falls `current` kein Dict war.
    pub current_raw: Option<String>,
}

impl Output {
    pub fn from_map(m: &HashMap<String, OwnedValue>) -> Self {
        let (current, current_raw) = match val(m, "current").map(plain) {
            Some(Value::Dict(d)) => (Some(Fields::from_map(&dict_to_map(&d))), None),
            Some(other) => (None, Some(other.to_string())),
            None => (None, None),
        };
        Self {
            name: val(m, "name").and_then(as_str).unwrap_or_default(),
            description: val(m, "description").and_then(as_str).unwrap_or_default(),
            make: val(m, "make").and_then(as_str).unwrap_or_default(),
            model: val(m, "model").and_then(as_str).unwrap_or_default(),
            serial: val(m, "serial").and_then(as_str).unwrap_or_default(),
            target: Fields::from_map(m),
            current,
            current_raw,
        }
    }

    fn pick<T: Copy>(&self, f: impl Fn(&Fields) -> Option<T>) -> Option<T> {
        f(&self.target).or_else(|| self.current.as_ref().and_then(&f))
    }

    fn pick_str(&self, f: impl Fn(&Fields) -> Option<&str>) -> Option<&str> {
        f(&self.target)
            .or_else(|| self.current.as_ref().and_then(f))
    }

    /// Aktiv laut Istwert, sonst laut Sollwert.
    pub fn enabled(&self) -> bool {
        self.pick(|f| f.enabled).unwrap_or(true)
    }

    pub fn transform(&self) -> &str {
        self.pick_str(|f| f.transform.as_deref()).unwrap_or("normal")
    }

    pub fn position(&self) -> (i32, i32) {
        self.pick(|f| f.position).unwrap_or((0, 0))
    }

    pub fn mode(&self) -> Option<(i32, i32)> {
        self.pick_str(|f| f.mode.as_deref()).and_then(parse_pair)
    }

    pub fn refresh(&self) -> Option<f64> {
        self.pick(|f| f.refresh)
    }

    pub fn scale(&self) -> f64 {
        self.pick(|f| f.scale).unwrap_or(1.0)
    }

    pub fn vrr(&self) -> bool {
        self.pick(|f| f.vrr).unwrap_or(false)
    }

    /// Logische Größe in Pixeln: Modus mal Skalierung, bei 90/270 Grad gedreht.
    pub fn size(&self) -> (i32, i32) {
        let (mut w, mut h) = self.mode().unwrap_or((1920, 1080));
        if matches!(
            self.transform(),
            "90" | "270" | "flipped-90" | "flipped-270"
        ) {
            std::mem::swap(&mut w, &mut h);
        }
        let scale = self.scale();
        (((w as f64) * scale) as i32, ((h as f64) * scale) as i32)
    }

    /// Felder, in denen Sollwert und Istwert auseinanderlaufen.
    pub fn mismatches(&self) -> Vec<&'static str> {
        let Some(cur) = &self.current else {
            return Vec::new();
        };
        let t = &self.target;
        let mut out = Vec::new();
        if t.enabled.is_some_and(|v| Some(v) != cur.enabled) {
            out.push("enabled");
        }
        if t.mode.is_some() && t.mode != cur.mode {
            out.push("mode");
        }
        if t.refresh.is_some_and(|v| cur.refresh.is_none_or(|c| (v - c).abs() > 0.01)) {
            out.push("refresh");
        }
        if t.position.is_some() && t.position != cur.position {
            out.push("position");
        }
        if t.scale.is_some_and(|v| cur.scale.is_none_or(|c| (v - c).abs() > 0.001)) {
            out.push("scale");
        }
        if t.transform.is_some() && t.transform != cur.transform {
            out.push("transform");
        }
        if t.vrr.is_some_and(|v| Some(v) != cur.vrr) {
            out.push("vrr");
        }
        out
    }
}

/// `"1920x1080"` oder `"0x0"` → zwei Zahlen.
pub fn parse_pair(s: &str) -> Option<(i32, i32)> {
    let (a, b) = s.trim().split_once('x')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

pub fn format_position(x: i32, y: i32) -> String {
    format!("{x}x{y}")
}

pub fn format_refresh(hz: Option<f64>) -> String {
    match hz {
        None => "–".into(),
        Some(v) if (v - v.round()).abs() < 0.005 => format!("{v:.0}"),
        Some(v) => format!("{v:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .into(),
    }
}

fn val(m: &HashMap<String, OwnedValue>, key: &str) -> Option<Value<'static>> {
    m.get(key).map(|v| Value::from(v.clone()))
}

/// `a{sv}`-Werte stecken in einer Variante; auspacken, damit der Typ-Vergleich greift.
fn plain(v: Value<'static>) -> Value<'static> {
    match v {
        Value::Value(inner) => plain(*inner),
        other => other,
    }
}

fn as_str(v: Value<'static>) -> Option<String> {
    match plain(v) {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

fn as_f64(v: Value<'static>) -> Option<f64> {
    match plain(v) {
        Value::F64(x) => Some(x),
        Value::U8(x) => Some(x as f64),
        Value::U16(x) => Some(x as f64),
        Value::U32(x) => Some(x as f64),
        Value::U64(x) => Some(x as f64),
        Value::I16(x) => Some(x as f64),
        Value::I32(x) => Some(x as f64),
        Value::I64(x) => Some(x as f64),
        _ => None,
    }
}

fn as_bool(v: Value<'static>) -> Option<bool> {
    match plain(v) {
        Value::Bool(b) => Some(b),
        _ => None,
    }
}

/// Position als `"0x0"` (Vertrag) oder als Dict mit `x`/`y`.
fn as_position(v: Value<'static>) -> Option<(i32, i32)> {
    match plain(v) {
        Value::Str(s) => parse_pair(&s),
        Value::Dict(d) => {
            let m = dict_to_map(&d);
            let get = |k: &str| val(&m, k).and_then(as_f64).map(|f| f as i32);
            Some((get("x")?, get("y")?))
        }
        _ => None,
    }
}

/// Ein `a{sv}`-Dict als Feld-Map lesen.
///
/// Die Werte stehen in einer Variante (`v`): sie werden hier als `OwnedValue`
/// belassen, damit `val` sie per `Value::from` wieder auspacken kann — die GUI
/// dekodiert tiefer verschachtelte Dicts (z. B. `current`) über dasselbe Helper.
pub fn dict_to_map(d: &Dict<'_, '_>) -> HashMap<String, OwnedValue> {
    d.iter()
        .filter_map(|(k, v)| {
            // keys koennen selbst in einer Variante stecken (bei verschachtelten
            // Dicts); sonst ist ihr Typ der String.
            let key = match k {
                Value::Str(s) => s.to_string(),
                Value::Value(inner) => match inner.as_ref() {
                    Value::Str(s) => s.to_string(),
                    _ => return None,
                },
                _ => return None,
            };
            Some((key, OwnedValue::try_from(v.clone()).ok()?))
        })
        .collect()
}

/// Ein Workspace in der GUI-Ansicht (`ListWorkspaces`).
#[derive(Clone, Debug, PartialEq)]
pub struct Workspace {
    /// Die Adresse: eine Nummer („11"), ein Name („Arbeit") oder „special:x".
    pub address: String,
    pub label: String,
    pub active: bool,
    pub occupied: bool,
    pub windows: u32,
}

/// Die Workspaces eines Ausgangs, nach seiner Rolle gruppiert.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub role: String,
    pub output: String,
    pub workspaces: Vec<Workspace>,
}

/// `ListWorkspaces` dekodieren: Rolle -> {output, workspaces: av}.
///
/// Das Wire-Format ist `a{sv}`: jeder Wert steht in einer Variante. Die Dekodierung
/// packt deshalb jede Variante aus, bevor sie ein Dict oder eine Liste erwartet.
pub fn groups_from_dict(
    raw: &HashMap<String, OwnedValue>,
) -> Result<Vec<Group>, String> {
    let mut groups: Vec<(u32, Group)> = Vec::new();
    for (role, entry) in raw {
        let plain_v = plain(Value::from(entry.clone()));
        let map = match plain_v {
            Value::Dict(d) => dict_to_map(&d),
            _ => return Err(format!("Rolle {role:?} ist kein Dict")),
        };
        let output = val(&map, "output").and_then(as_str).unwrap_or_default();
        // Blocker g: die Anzeigereihenfolge steht im `order`-Feld, nicht im
        // Wörterbuch (das ein HashMap ist).
        let order = val(&map, "order").and_then(as_f64).unwrap_or(u32::MAX as f64) as u32;
        let workspaces = match val(&map, "workspaces").map(plain) {
            Some(Value::Array(array)) => array
                .iter()
                .filter_map(|item| {
                    let map = match plain(item.clone()) {
                        Value::Dict(d) => dict_to_map(&d),
                        _ => return None,
                    };
                    Some(Workspace {
                        address: val(&map, "address").and_then(as_str).unwrap_or_default(),
                        label: val(&map, "label").and_then(as_str).unwrap_or_default(),
                        active: val(&map, "active").and_then(as_bool).unwrap_or(false),
                        occupied: val(&map, "occupied").and_then(as_bool).unwrap_or(false),
                        windows: val(&map, "windows").and_then(as_f64).unwrap_or(0.0) as u32,
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        groups.push((order, Group {
            role: role.clone(),
            output,
            workspaces,
        }));
    }
    groups.sort_by_key(|(order, _)| *order);
    Ok(groups.into_iter().map(|(_, group)| group).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(target: Fields, current: Fields) -> Output {
        Output {
            name: "DP-5".into(),
            description: "LG 22EA63".into(),
            make: "LG".into(),
            model: "22EA63".into(),
            serial: "1".into(),
            target,
            current: Some(current),
            current_raw: None,
        }
    }

    #[test]
    fn rotated_outputs_swap_width_and_height() {
        let t = Fields {
            mode: Some("1920x1080".into()),
            transform: Some("90".into()),
            ..Default::default()
        };
        let o = output(t, Fields::default());
        assert_eq!(o.size(), (1080, 1920));
    }

    #[test]
    fn mismatches_name_only_the_fields_that_differ() {
        let target = Fields {
            mode: Some("1920x1080".into()),
            position: Some((0, 0)),
            scale: Some(1.0),
            ..Default::default()
        };
        let current = Fields {
            mode: Some("640x480".into()),
            position: Some((0, 0)),
            scale: Some(1.0),
            ..Default::default()
        };
        let o = output(target, current);
        assert_eq!(o.mismatches(), vec!["mode"]);
    }

    #[test]
    fn missing_fields_are_not_mismatches() {
        let o = output(Fields::default(), Fields::default());
        assert!(o.mismatches().is_empty());
    }

    #[test]
    fn groups_from_dict_decodes_the_contract_shape() {
        let dict_entry = |fields: &[(&str, OwnedValue)]| -> HashMap<String, OwnedValue> {
            fields
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.clone()))
                .collect()
        };
        let entry = dict_entry(&[
            ("address", OwnedValue::from(zbus::zvariant::Str::from("1"))),
            ("label", OwnedValue::from(zbus::zvariant::Str::from("1"))),
            ("active", OwnedValue::from(true)),
            ("occupied", OwnedValue::from(true)),
            ("windows", OwnedValue::from(2u32)),
        ]);
        let group = dict_entry(&[
            ("output", OwnedValue::from(zbus::zvariant::Str::from("DP-5"))),
            (
                "workspaces",
                OwnedValue::try_from(Value::Array(
                    vec![Value::Dict(
                        entry
                            .iter()
                            .map(|(k, v)| {
                                (
                                    Value::Str(zbus::zvariant::Str::from(k.clone())),
                                    Value::from(v.clone()),
                                )
                            })
                            .collect::<HashMap<_, _>>()
                            .into(),
                    )]
                    .into(),
                ))
                .ok()
                .unwrap(),
            ),
        ]);
        let raw: HashMap<String, OwnedValue> =
            HashMap::from([("main".into(), OwnedValue::try_from(Value::Dict(
                group
                    .iter()
                    .map(|(k, v)| {
                        (
                            Value::Str(zbus::zvariant::Str::from(k.clone())),
                            Value::Value(Box::new(Value::from(v.clone()))),
                        )
                    })
                    .collect::<HashMap<_, _>>()
                    .into(),
            )).ok().unwrap())]);
        let groups = groups_from_dict(&raw).expect("decode");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].role, "main");
        assert_eq!(groups[0].output, "DP-5");
        assert_eq!(groups[0].workspaces.len(), 1);
        let w = &groups[0].workspaces[0];
        assert_eq!(w.address, "1");
        assert_eq!(w.label, "1");
        assert!(w.active && w.occupied && w.windows == 2);
    }
}
