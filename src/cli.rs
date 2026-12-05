//! Kommandozeile: `shm status | apply | set | daemon`; `shmd` startet den Daemon.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::config::{Config, Rule, Transform};
use crate::engine::{self, Outcome, Reconcile};
use crate::hypr::Ipc;
use crate::state::StateFile;
use crate::wlr::Client;

#[derive(Debug, Default)]
pub struct Args {
    pub cmd: String,
    pub config: Option<PathBuf>,
    pub state: Option<PathBuf>,
    pub bind_version: Option<u32>,
    pub dry_run: bool,
    pub no_selfcheck: bool,
    pub verbose: bool,
    pub rest: Vec<String>,
}

const HELP: &str = "\
shm — Smart Hyprland Monitors

  shm status                     Ausgaenge, Regeln, geplante Aenderungen, Zustandsdatei
  shm apply                      Regeln jetzt anwenden und verifizieren
  shm reload                     Config neu laden (ueber shmd, sonst wie `apply`)
  shm set <ausgang> feld=wert…   einmalig setzen, ohne die Config zu aendern
  shm daemon                     Daemon (Ereignisse beobachten, Regeln anwenden)
  shmd                           dasselbe wie `shm daemon`

Felder fuer `set`: enabled, mode, refresh, position, scale, transform, vrr
  Beispiel: shm set DP-5 position=0,0 transform=90

Gemeinsame Schalter:
  --config PATH        statt ~/.config/smart-hyprland-monitors/config.toml
  --state PATH         statt $XDG_STATE_HOME/smart-hyprland-monitors/state.json
  --bind-version N     wlr-output-management mit einer kleineren Version binden
  --no-selfcheck       Erst-Manager-Pruefung ueberspringen
  --dry-run            nur zeigen, was `apply` tun wuerde
  --verbose            Protokoll-Ereignisse nach stderr
";

pub fn parse(argv: Vec<String>, default_cmd: Option<&str>) -> Result<Args, String> {
    let mut args = Args {
        cmd: default_cmd.unwrap_or("").to_string(),
        ..Default::default()
    };
    let mut it = argv.into_iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .ok_or_else(|| format!("{name} braucht einen Wert"))
        };
        match arg.as_str() {
            "--config" => args.config = Some(PathBuf::from(value("--config")?)),
            "--state" => args.state = Some(PathBuf::from(value("--state")?)),
            "--bind-version" => {
                args.bind_version = Some(
                    value("--bind-version")?
                        .parse()
                        .map_err(|_| "--bind-version braucht eine Zahl".to_string())?,
                )
            }
            "--dry-run" => args.dry_run = true,
            "--no-selfcheck" => args.no_selfcheck = true,
            "--verbose" => args.verbose = true,
            "-h" | "--help" | "help" => args.cmd = "help".to_string(),
            other if other.starts_with("--") => {
                return Err(format!("unbekannter Schalter {other} — siehe `shm help`"));
            }
            other if args.cmd.is_empty() => args.cmd = other.to_string(),
            other => args.rest.push(other.to_string()),
        }
    }
    if args.cmd.is_empty() {
        return Err("kein Befehl — siehe `shm help`".to_string());
    }
    Ok(args)
}

pub fn run(default_cmd: Option<&str>) -> Result<i32, String> {
    let args = parse(std::env::args().skip(1).collect(), default_cmd)?;
    match args.cmd.as_str() {
        "status" => status(&args),
        "apply" => apply(&args),
        "reload" => reload(&args),
        "set" => set(&args),
        "daemon" | "run" => daemon(&args),
        "help" => {
            print!("{HELP}");
            Ok(0)
        }
        other => Err(format!("unbekannter Befehl {other:?} — siehe `shm help`")),
    }
}

fn config_path(args: &Args) -> PathBuf {
    args.config.clone().unwrap_or_else(Config::default_path)
}

fn state_path(args: &Args) -> PathBuf {
    args.state.clone().unwrap_or_else(StateFile::default_path)
}

fn load_config(args: &Args) -> Result<Config, String> {
    Config::load(&config_path(args))
}

fn connect(args: &Args) -> Result<Client, String> {
    Client::connect(args.verbose, args.bind_version)
}

fn warn_other_manager(check: &engine::Check) {
    let suspects = engine::suspected_managers();
    eprintln!("shm: WARNUNG: Ein anderer wlr-output-management-Client haelt die Eintraege.");
    eprintln!(
        "shm:           Anwenden bleibt wirkungslos, Hyprland antwortet trotzdem mit succeeded."
    );
    eprintln!("shm:           Pruefung: {}", check.detail);
    if suspects.is_empty() {
        eprintln!("shm:           Kein bekannter Prozess gefunden (kanshi, wlr-randr, …).");
    } else {
        eprintln!("shm:           Verdaechtige Prozesse: {}", suspects.join(", "));
    }
    eprintln!(
        "shm:           shmd muss der einzige Client sein: kanshi beenden und die Skripte, \
         die es aufrufen (display-mode, lid-display, monitor-sync), auf shm umstellen."
    );
}

fn selfcheck(
    args: &Args,
    client: &mut Client,
    ipc: &Ipc,
    config: &Config,
) -> Result<Option<bool>, String> {
    if args.no_selfcheck {
        println!("Erst-Manager-Pruefung: uebersprungen (--no-selfcheck)");
        return Ok(None);
    }
    let heads = client.heads();
    let Some(target) = engine::pick_probe_head(config, &heads, ipc) else {
        println!("Erst-Manager-Pruefung: kein Ausgang mit Regel — nichts zu pruefen");
        return Ok(None);
    };
    let check = engine::selfcheck(client, ipc, &target)?;
    println!("Erst-Manager-Pruefung: {}", check.detail);
    if !check.effective {
        warn_other_manager(&check);
    }
    Ok(Some(check.effective))
}

fn print_plan(reconcile: &Reconcile) {
    for entry in &reconcile.plan.entries {
        let rule = entry.rule.as_deref().unwrap_or("(keine Regel)");
        if entry.unmet.is_empty() {
            println!("  {:<12} passt        Regel: {rule}", entry.head);
        } else {
            println!(
                "  {:<12} aendern       Regel: {rule} — {}",
                entry.head,
                entry.unmet.join("; ")
            );
        }
    }
}

fn print_outcome(outcome: &Outcome) -> Result<(), String> {
    println!("Hyprland antwortet: {}", outcome.status.as_str());
    for (head, items) in &outcome.requested {
        println!("  {head}: {}", items.join("; "));
    }
    if outcome.unmet.is_empty() {
        println!("Verifikation: alle Aenderungen sind angekommen");
        return Ok(());
    }
    println!("Verifikation: NICHT angekommen");
    for (head, items) in &outcome.unmet {
        println!("  {head}: {}", items.join("; "));
    }
    Err(
        "Aenderungen wurden nicht angewendet — vermutlich haelt ein anderer \
         wlr-output-management-Client die Eintraege"
            .to_string(),
    )
}

/// Der laufende Daemon, falls einer antwortet. `shm` spricht dann ueber D-Bus mit ihm:
/// ein eigener `zwlr_output_manager_v1`-Client waere der zweite Manager und wirkungslos.
fn daemon_client() -> Option<shm_dbus::Client> {
    let client = shm_dbus::Client::session().ok()?;
    client.status().ok().map(|_| client)
}

fn patch_from_rule(rule: &Rule) -> shm_dbus::OutputPatch {
    shm_dbus::OutputPatch {
        enabled: rule.enabled,
        mode: rule.mode.clone(),
        refresh: rule.refresh,
        position: rule.position.map(|p| format!("{}x{}", p[0], p[1])),
        scale: rule.scale,
        transform: rule
            .transform
            .as_ref()
            .and_then(|t| t.to_wlr().ok())
            .map(engine::transform_name),
        vrr: rule.vrr,
    }
}

fn status_via_daemon(client: &shm_dbus::Client) -> Result<i32, String> {
    let status = client.status().map_err(|e| format!("shmd: {e}"))?;
    let outputs = client.list_outputs().map_err(|e| format!("shmd: {e}"))?;
    println!(
        "shmd {} — {}",
        status.version,
        if status.other_manager {
            "WARNUNG: ein anderer Client haelt die Eintraege"
        } else {
            "einziger Ausgangs-Client"
        }
    );
    println!(
        "{:<10} {:<11} {:>7} {:<11} {:>5} {:<12} abweichung",
        "ausgang", "modus", "refresh", "position", "scale", "transform"
    );
    for output in &outputs {
        let (desired, current) = (&output.desired, &output.current);
        let mut diff = Vec::new();
        if desired.enabled != current.enabled {
            diff.push("enabled");
        }
        if desired.mode != current.mode {
            diff.push("mode");
        }
        if (desired.refresh - current.refresh).abs() > 0.01 {
            diff.push("refresh");
        }
        if desired.position != current.position {
            diff.push("position");
        }
        if (desired.scale - current.scale).abs() > 0.001 {
            diff.push("scale");
        }
        if desired.transform != current.transform {
            diff.push("transform");
        }
        if desired.vrr != current.vrr {
            diff.push("vrr");
        }
        println!(
            "{:<10} {:<11} {:>7.3} {:<11} {:>5.2} {:<12} {}",
            output.name,
            current.mode,
            current.refresh,
            current.position,
            current.scale,
            current.transform,
            if diff.is_empty() {
                "–".to_string()
            } else {
                diff.join(", ")
            }
        );
    }
    Ok(0)
}

fn status(args: &Args) -> Result<i32, String> {
    if let Some(client) = daemon_client() {
        return status_via_daemon(&client);
    }
    let config = load_config(args)?;
    let ipc = Ipc::new()?;
    let mut client = connect(args)?;
    client.refresh()?;
    let heads = client.heads();
    let monitors = ipc.monitors()?;
    let plan = engine::plan(&config, &heads, &monitors);

    println!(
        "Protokoll: zwlr_output_manager_v1 angeboten={} gebunden={}",
        client.offered_version(),
        client.bound_version()
    );
    println!("Ausgaenge (Ist aus Hyprland-IPC):");
    for head in &heads {
        let current = monitors.iter().find(|m| m.name == head.name);
        let entry = plan.entries.iter().find(|e| e.head == head.name);
        let rule = entry.and_then(|e| e.rule.as_deref()).unwrap_or("(keine Regel)");
        let identity = if head.make.is_empty() && head.model.is_empty() {
            format!("name={}", head.name)
        } else {
            format!(
                "make={} model={} serial={}",
                head.make,
                head.model,
                if head.serial.is_empty() { "-" } else { &head.serial }
            )
        };
        match current {
            Some(m) => println!(
                "  {:<12} {}x{}@{:.3}Hz pos {},{} scale {} transform {} vrr {} — {identity} — Regel: {rule}",
                head.name,
                m.width,
                m.height,
                m.refresh_rate,
                m.x,
                m.y,
                m.scale,
                engine::transform_name(m.transform),
                if m.vrr { "an" } else { "aus" }
            ),
            None => println!("  {:<12} ausgeschaltet — {identity} — Regel: {rule}", head.name),
        }
    }
    println!("Geplant:");
    if plan.needs_apply() {
        for entry in plan.entries.iter().filter(|e| !e.unmet.is_empty()) {
            println!("  {}: {}", entry.head, entry.unmet.join("; "));
        }
    } else {
        println!("  nichts zu tun — alle Regeln stimmen mit dem Ist-Zustand ueberein");
    }

    let path = state_path(args);
    match StateFile::read(&path) {
        Ok(state) => println!(
            "Zustand: {} (effective={:?}, geschrieben {})",
            path.display(),
            state.effective,
            state.unix_seconds
        ),
        Err(_) => println!("Zustand: {} — noch nicht geschrieben", path.display()),
    }
    let suspects = engine::suspected_managers();
    if !suspects.is_empty() {
        println!("Hinweis: laufende Prozesse mit wlr-output-management: {}", suspects.join(", "));
    }
    Ok(0)
}

fn apply(args: &Args) -> Result<i32, String> {
    if !args.dry_run
        && let Some(client) = daemon_client()
    {
        client.apply().map_err(|e| format!("shmd: {e}"))?;
        println!("Regeln angewendet (ueber shmd)");
        return Ok(0);
    }
    let config = load_config(args)?;
    let ipc = Ipc::new()?;
    let mut client = connect(args)?;
    let effective = selfcheck(args, &mut client, &ipc, &config)?;

    if args.dry_run {
        client.refresh()?;
        let heads = client.heads();
        let monitors = ipc.monitors()?;
        let plan = engine::plan(&config, &heads, &monitors);
        println!("Trockenlauf:");
        for entry in &plan.entries {
            println!(
                "  {:<12} {}",
                entry.head,
                if entry.unmet.is_empty() {
                    "passt".to_string()
                } else {
                    entry.unmet.join("; ")
                }
            );
        }
        return Ok(0);
    }

    let reconcile = engine::reconcile(&mut client, &ipc, &config, &state_path(args), effective)?;
    println!("Regeln gegen Ist-Zustand:");
    print_plan(&reconcile);
    match &reconcile.outcome {
        None => {
            println!("Nichts angewendet.");
            Ok(0)
        }
        Some(outcome) => match print_outcome(outcome) {
            Ok(()) => Ok(0),
            Err(e) => {
                eprintln!("shm: {e}");
                Ok(1)
            }
        },
    }
}

fn reload(args: &Args) -> Result<i32, String> {
    if let Some(client) = daemon_client() {
        client.reload().map_err(|e| format!("shmd: {e}"))?;
        println!("Config neu geladen und angewendet (ueber shmd)");
        return Ok(0);
    }
    load_config(args)?;
    apply(args)
}

fn set_pair(rule: &mut Rule, key: &str, value: &str) -> Result<(), String> {
    let parse_bool = |v: &str| {
        match v.to_ascii_lowercase().as_str() {
            "true" | "an" | "1" => Ok(true),
            "false" | "aus" | "0" => Ok(false),
            other => Err(format!("{key}: {other:?} ist kein Wahrheitswert")),
        }
    };
    let parse_num = |v: &str| {
        v.parse::<f64>()
            .map_err(|_| format!("{key}: {v:?} ist keine Zahl"))
    };
    match key {
        "enabled" => rule.enabled = Some(parse_bool(value)?),
        "vrr" => rule.vrr = Some(parse_bool(value)?),
        "mode" => rule.mode = Some(value.to_string()),
        "refresh" => rule.refresh = Some(parse_num(value)?),
        "scale" => rule.scale = Some(parse_num(value)?),
        "position" => {
            let (x, y) = value
                .split_once(',')
                .ok_or_else(|| format!("position: {value:?} — erwartet X,Y"))?;
            rule.position = Some([
                x.trim().parse().map_err(|_| format!("position: {x:?} ist keine Zahl"))?,
                y.trim().parse().map_err(|_| format!("position: {y:?} ist keine Zahl"))?,
            ]);
        }
        "transform" => {
            rule.transform = Some(match value.parse::<u32>() {
                Ok(degrees) => Transform::Degrees(degrees),
                Err(_) => Transform::Name(value.to_string()),
            });
        }
        "name" | "make" | "model" | "serial" => {
            return Err(format!(
                "{key} ist Identitaet und gehoert in die Config, nicht in `set`"
            ));
        }
        other => {
            return Err(format!(
                "unbekanntes Feld {other:?} — erlaubt sind enabled, mode, refresh, \
                 position, scale, transform, vrr"
            ));
        }
    }
    Ok(())
}

fn set(args: &Args) -> Result<i32, String> {
    if args.rest.len() < 2 {
        return Err("set braucht <ausgang> und mindestens ein feld=wert".to_string());
    }
    let name = args.rest[0].clone();
    let mut rule = Rule::default();
    for pair in &args.rest[1..] {
        let (key, value) = pair
            .split_once('=')
            .ok_or_else(|| format!("{pair:?} — erwartet feld=wert"))?;
        set_pair(&mut rule, key, value)?;
    }
    rule.validate_properties()?;
    if rule == Rule::default() {
        return Err("kein Feld gesetzt".to_string());
    }
    if let Some(client) = daemon_client() {
        client
            .set_output(&name, &patch_from_rule(&rule))
            .map_err(|e| format!("shmd: {e}"))?;
        println!("Setze einmalig (Config bleibt unveraendert): {name}");
        return Ok(0);
    }

    let ipc = Ipc::new()?;
    let mut client = connect(args)?;
    client.refresh()?;
    let heads = client.heads();
    if !heads.iter().any(|h| h.name == name) {
        let known: Vec<&str> = heads.iter().map(|h| h.name.as_str()).collect();
        return Err(format!(
            "Ausgang {name:?} nicht gefunden — vorhanden: {}",
            known.join(", ")
        ));
    }
    let change = engine::change_from_rule(&rule)?;
    let mut changes = HashMap::new();
    changes.insert(name.clone(), change);
    println!("Setze einmalig (Config bleibt unveraendert): {name}");
    let outcome = engine::apply_changes(&mut client, &ipc, &changes)?;

    let config = Config::load(&config_path(args)).unwrap_or_else(|e| {
        eprintln!("shm: Config nicht geladen ({e}) — Zustand ohne Regelbezug");
        Config::default()
    });
    let monitors = ipc.monitors()?;
    let state = engine::build_state(&client.heads(), &monitors, &config, None);
    state.write(&state_path(args))?;

    match print_outcome(&outcome) {
        Ok(()) => Ok(0),
        Err(e) => {
            eprintln!("shm: {e}");
            Ok(1)
        }
    }
}

fn daemon(args: &Args) -> Result<i32, String> {
    crate::daemon::run(crate::daemon::Options {
        config: config_path(args),
        state: state_path(args),
        verbose: args.verbose,
        bind_version: args.bind_version,
        selfcheck: !args.no_selfcheck,
    })?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(argv: &[&str]) -> Result<Args, String> {
        parse(argv.iter().map(|s| s.to_string()).collect(), None)
    }

    #[test]
    fn parses_command_and_flags() {
        let args = parse_args(&["apply", "--config", "/tmp/c.toml", "--dry-run"]).unwrap();
        assert_eq!(args.cmd, "apply");
        assert_eq!(args.config, Some(PathBuf::from("/tmp/c.toml")));
        assert!(args.dry_run);
        assert!(args.rest.is_empty());
    }

    #[test]
    fn keeps_positional_arguments_for_set() {
        let args = parse_args(&["set", "DP-5", "position=0,1", "transform=90"]).unwrap();
        assert_eq!(args.cmd, "set");
        assert_eq!(args.rest, vec!["DP-5", "position=0,1", "transform=90"]);
    }

    #[test]
    fn default_command_is_used_when_none_is_given() {
        let args = parse(vec!["--verbose".to_string()], Some("daemon")).unwrap();
        assert_eq!(args.cmd, "daemon");
        assert!(args.verbose);
    }

    #[test]
    fn unknown_flag_and_missing_value_are_errors() {
        assert!(parse_args(&["--kaputt"]).is_err());
        assert!(parse_args(&["apply", "--config"]).is_err());
        assert!(parse_args(&[]).is_err());
    }

    #[test]
    fn help_is_a_command() {
        assert_eq!(parse_args(&["--help"]).unwrap().cmd, "help");
        assert_eq!(parse_args(&["help"]).unwrap().cmd, "help");
    }

    #[test]
    fn set_pair_fills_every_property() {
        let mut rule = Rule::default();
        set_pair(&mut rule, "enabled", "true").unwrap();
        set_pair(&mut rule, "position", "10,20").unwrap();
        set_pair(&mut rule, "scale", "1.25").unwrap();
        set_pair(&mut rule, "transform", "270").unwrap();
        set_pair(&mut rule, "vrr", "aus").unwrap();
        set_pair(&mut rule, "mode", "1920x1080").unwrap();
        set_pair(&mut rule, "refresh", "60").unwrap();
        assert_eq!(rule.enabled, Some(true));
        assert_eq!(rule.position, Some([10, 20]));
        assert_eq!(rule.scale, Some(1.25));
        assert_eq!(rule.transform, Some(Transform::Degrees(270)));
        assert_eq!(rule.vrr, Some(false));
        assert_eq!(rule.mode.as_deref(), Some("1920x1080"));
        assert_eq!(rule.refresh, Some(60.0));
    }

    #[test]
    fn set_pair_rejects_unknown_fields_and_identity() {
        let mut rule = Rule::default();
        let err = set_pair(&mut rule, "modus", "1920x1080").unwrap_err();
        assert!(err.contains("unbekanntes Feld"), "{err}");
        let err = set_pair(&mut rule, "make", "LG").unwrap_err();
        assert!(err.contains("Identitaet"), "{err}");
        assert!(set_pair(&mut rule, "position", "nur-x").is_err());
        assert!(set_pair(&mut rule, "scale", "abc").is_err());
        assert!(set_pair(&mut rule, "enabled", "vielleicht").is_err());
    }

    #[test]
    fn set_pair_accepts_transform_names() {
        let mut rule = Rule::default();
        set_pair(&mut rule, "transform", "flipped-90").unwrap();
        assert_eq!(rule.transform, Some(Transform::Name("flipped-90".into())));
    }

}
