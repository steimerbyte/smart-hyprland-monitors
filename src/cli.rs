//! Kommandozeile: `shm status | apply | set | undo | explain | doctor | daemon`; `shmd`
//! startet den Daemon.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::config::{Config, Rule, Transform};
use crate::engine::{self, Outcome, Reconcile};
use crate::hypr::Ipc;
use crate::roles::{self, Candidate, RolePlan};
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
    pub json: bool,
    pub rest: Vec<String>,
}

const HELP: &str = "\
shm — Smart Hyprland Monitors

  shm status [--json]            Ausgaenge, Regeln, geplante Aenderungen, Zustandsdatei
  shm apply                      Regeln jetzt anwenden und verifizieren
  shm reload                     Config neu laden (ueber shmd, sonst wie `apply`)
  shm set <ausgang> feld=wert…   einmalig setzen, ohne die Config zu aendern
  shm undo                       letzte angewendete Aenderung zuruecknehmen
  shm explain <ausgang>          warum ein Ausgang so behandelt wird
  shm rescue [--json]            Rettungsmodus: alle Ausgaenge an, preferred, Scale 1, nebeneinander
  shm doctor [--json]            Sammelpruefung: Daemon, Manager, Config, Inhibitor, Pfade
  shm daemon                     Daemon (Ereignisse beobachten, Regeln anwenden)
  shmd                           dasselbe wie `shm daemon`

Workspace-Steuerung (erst mit [workspaces] enabled = true):
  shm workspaces [--json]        Workspaces je Rolle und Ausgang listen
  shm workspaces set <rolle> <ids…>   Nummern der Rolle in der Config setzen (haltbar)
  shm workspace <id>             auf den Workspace wechseln — <id> ist die Adresse
                                 (Nummer, Name oder special:x; benannte Workspaces
                                 haben keine Hyprland-ID)
  shm workspace move <id> <monitor>   zur Laufzeit verschieben — der Daemon zieht ihn zurueck,
                                 solange die Rollen-Zuordnung gilt; haltbar ist nur `workspaces set`
  shm workspace special          den Special-Workspace des fokussierten Ausgangs umschalten

Felder fuer `set`: enabled, mode, refresh, position, scale, transform, vrr

Gemeinsame Schalter:
  --config PATH        statt ~/.config/smart-hyprland-monitors/config.toml
  --state PATH         statt $XDG_STATE_HOME/smart-hyprland-monitors/state.json
  --bind-version N     wlr-output-management mit einer kleineren Version binden
  --no-selfcheck       Erst-Manager-Pruefung ueberspringen
  --dry-run            nur zeigen, was `apply` tun wuerde
  --json               maschinenlesbare Ausgabe (status, doctor, rescue)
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
            "--json" => args.json = true,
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
        "undo" => undo(&args),
        "explain" => explain(&args),
        "rescue" => rescue(&args),
        "doctor" => doctor(&args),
        "workspaces" => workspaces_command(&args),
        "workspace" => workspace_command(&args),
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

/// Deckelzustand aus logind. Nicht lesbar (kein logind) heisst „offen" — dann
/// unterdrueckt der Plan nichts.
fn lid_closed() -> bool {
    lid::lid_closed().unwrap_or(false)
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
    let connected = ipc.monitors_all()?;
    let with_windows = ipc.monitors_with_windows().unwrap_or_default();
    let Some(target) = engine::pick_probe_head(config, &heads, &connected, &with_windows) else {
        println!(
            "Erst-Manager-Pruefung: uebersprungen — kein aktiver Ausgang mit Regel \
             (ein vom Deckel abgeschaltetes Panel ist unbrauchbar)"
        );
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
        let role = role_note(entry.role.as_deref(), entry.auto);
        if entry.unmet.is_empty() {
            println!("  {:<12} passt        Regel: {rule} — {role}", entry.head);
        } else {
            println!(
                "  {:<12} aendern       Regel: {rule} — {role} — {}",
                entry.head,
                entry.unmet.join("; ")
            );
        }
    }
}

/// Die Rolle in der Statusausgabe — automatisch platzierte Ausgaenge sind gekennzeichnet.
fn role_note(role: Option<&str>, auto: bool) -> String {
    match role {
        Some(role) if auto => format!("Rolle: {role} (automatisch platziert)"),
        Some(role) => format!("Rolle: {role}"),
        None => "Rolle: -".to_string(),
    }
}

/// Die Rollenvergabe aus den Ausgaengen des Daemons.
///
/// Der Daemon rechnet sie genauso: Identitaet (make/model/serial) und Flaeche. Die
/// Groesse kommt aus dem gemeldeten Modus ("1920x1080").
fn roles_from_outputs(config: &Config, outputs: &[shm_dbus::Output]) -> RolePlan {
    let candidates: Vec<Candidate> = outputs
        .iter()
        .map(|output| {
            let (width, height) = match output.current.mode.split_once('x') {
                Some((w, h)) => (
                    w.trim().parse().unwrap_or(0),
                    h.trim().parse().unwrap_or(0),
                ),
                None => (0, 0),
            };
            Candidate {
                name: output.name.clone(),
                make: output.make.clone(),
                model: output.model.clone(),
                serial: output.serial.clone(),
                width,
                height,
            }
        })
        .collect();
    roles::assign(config, &candidates)
}

/// Ist der Ausgang automatisch platziert? Ohne passende Regel ist er es (N+1).
fn is_auto(config: &Config, output: &shm_dbus::Output) -> bool {
    config
        .rule_for(&crate::config::HeadId {
            name: output.name.clone(),
            make: output.make.clone(),
            model: output.model.clone(),
            serial: output.serial.clone(),
        })
        .is_none()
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

/// Die Workspace-Ansicht: zuerst der Daemon (er kennt den Rollenplan), sonst direkt.
fn workspaces(args: &Args) -> Result<i32, String> {
    let config = load_config(args)?;
    if !config.workspaces.enabled() {
        return Err(shm_dbus::WORKSPACES_DISABLED.to_string());
    }
    let groups = if let Some(client) = daemon_client() {
        client.list_workspaces().map_err(|e| format!("shmd: {e}"))?
    } else {
        // Direkt: eigener wlr-Client nur, wenn kein Daemon läuft.
        let mut client = connect(args)?;
        client.refresh()?;
        let heads = client.heads();
        let ipc = Ipc::new()?;
        let monitors = ipc.monitors()?;
        let workspaces = ipc.workspaces()?;
        let plan = roles::assign(&config, &engine::candidates(&heads, &monitors));
        let options = crate::workspaces::WorkspaceOptions::from_config(&config);
        crate::workspaces::build(&plan, &monitors, &workspaces, &options)
            .into_iter()
            .map(|group| shm_dbus::WorkspaceGroup {
                role: group.role,
                output: group.output,
                workspaces: group
                    .workspaces
                    .into_iter()
                    .map(|entry| shm_dbus::WorkspaceEntry {
                        address: entry.address,
                        label: entry.label,
                        active: entry.active,
                        occupied: entry.occupied,
                        windows: entry.windows as u32,
                    })
                    .collect(),
            })
            .collect()
    };
    if args.json {
        print_json(&workspaces_json(&groups))?;
        return Ok(0);
    }
    for group in &groups {
        println!("{} ({})", group.role, group.output);
        if group.workspaces.is_empty() {
            println!("  (keine)");
        }
        for entry in &group.workspaces {
            let label = if entry.label.is_empty() {
                format!("#{}", entry.address)
            } else {
                format!("#{} {}", entry.address, entry.label)
            };
            let marks = format!(
                "{}{}",
                if entry.active { "aktiv " } else { "" },
                if entry.occupied { "belegt" } else { "" }
            );
            println!("  {label:<14} {marks} {} Fenster", entry.windows);
        }
    }
    Ok(0)
}

/// `shm workspaces --json` — die Gruppen, Schluessel englisch.
fn workspaces_json(groups: &[shm_dbus::WorkspaceGroup]) -> serde_json::Value {
    serde_json::json!({
        "workspaces": groups.iter().map(|group| serde_json::json!({
            "role": group.role,
            "output": group.output,
            "workspaces": group.workspaces.iter().map(|entry| serde_json::json!({
                "address": entry.address,
                "label": entry.label,
                "active": entry.active,
                "occupied": entry.occupied,
                "windows": entry.windows,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// `shm workspaces set …` — der Unterbefehl der Listen-Ansicht.
fn workspaces_command(args: &Args) -> Result<i32, String> {
    if args.rest.first().map(String::as_str) != Some("set") {
        return workspaces(args);
    }
    let mut rest = args.rest[1..].iter();
    let role = rest
        .next()
        .ok_or_else(|| "shm workspaces set <rolle> <ids…>".to_string())?
        .clone();
    let ids: Vec<i32> = rest
        .flat_map(|token| token.split([',', ' ']))
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse()
                .map_err(|_| format!("Workspace-Nummer {part:?}: keine Zahl"))
        })
        .collect::<Result<_, _>>()?;
    workspaces_set_role(&role, &ids, args.config.clone())
}

/// Der Kern von `shm workspaces set` — ohne `Args`, damit die CLI ihn getestet.
fn workspaces_set_role(role: &str, ids: &[i32], config: Option<PathBuf>) -> Result<i32, String> {
    if !crate::config::valid_role(role) {
        return Err(format!("rolle {role:?}: erlaubt sind Buchstaben, Ziffern, `-` und `_`"));
    }
    // Blocker d: ein Optionsfeld ist kein Rollenname.
    if crate::config::WORKSPACE_OPTIONS.contains(&role) {
        return Err(format!(
            "rolle {role:?}: \"{role}\" ist ein Optionsfeld, kein Rollenname"
        ));
    }
    if ids.is_empty() {
        return Err(format!("rolle {role:?}: mindestens eine Workspace-Nummer"));
    }
    if ids.iter().any(|id| *id <= 0) {
        return Err(format!("Workspace-Nummern muessen positiv sein: {ids:?}"));
    }
    let path = config.unwrap_or_else(Config::default_path);
    // Blocker c/e: unter der Schreibsperre lesen, editieren, validieren, schreiben.
    // Fehlt der Abschnitt noch ganz, wird die **ganze** Map geschrieben (Blocker d).
    crate::config_edit::with_config_lock(&path, |text| {
        let config = crate::config::Config::parse(text, &path)
            .map_err(|e| format!("Config {}: {e}", path.display()))?;
        let has_section = !config.workspaces.roles.is_empty();
        let mut edited = crate::config_edit::set_workspace_numbers_text(text, role, ids)?;
        if !has_section {
            // Nur die eine Rolle wurde gesetzt — die übrigen Rollen der Vorgabe mit
            // eintragen, damit `[workspaces]` vollstaendig ist.
            let defaults = crate::config::WorkspacesSection::default_roles();
            let mut lines: Vec<String> = edited.lines().map(str::to_string).collect();
            // Nach der `<role>`-Zeile die fehlenden Rollen der Vorgabe einfügen.
            let section = lines
                .iter()
                .position(|line| line.trim() == "[workspaces]")
                .ok_or_else(|| "kein [workspaces]-Abschnitt nach dem Einfuegen".to_string())?;
            let end = lines[section + 1..]
                .iter()
                .position(|line| line.trim_start().starts_with('['))
                .map(|offset| section + 1 + offset)
                .unwrap_or(lines.len());
            let mut inserts = Vec::new();
            for (other_role, numbers) in &defaults {
                if other_role == role {
                    continue;
                }
                if lines[section + 1..end].iter().any(|line| {
                    crate::config_edit::is_key_line(line, other_role)
                }) {
                    continue;
                }
                inserts.push(format!(
                    "{other_role} = [{}]",
                    numbers.iter().map(i32::to_string).collect::<Vec<_>>().join(", ")
                ));
            }
            for line in inserts {
                lines.push(line);
            }
            edited = lines.join("\n");
            edited.push('\n');
        }
        Ok(edited)
    })?;
    println!(
        "workspaces.{role} = [{}]",
        ids.iter().map(i32::to_string).collect::<Vec<_>>().join(", ")
    );
    // Blocker d: mit laufendem Daemon neu laden und den Erfolg melden.
    match daemon_client() {
        Some(client) => match client.reload() {
            Ok(applied) => {
                if applied {
                    println!("Daemon neu geladen — die Regel wirkt.");
                } else {
                    println!("Daemon neu geladen — die Regeln stimmten bereits.");
                }
            }
            Err(e) => println!("Daemon neu geladen: {e} (shm reload erneut versuchen)"),
        },
        None => println!("(shm reload oder shm apply, damit die Regel wirkt)"),
    }
    Ok(0)
}

/// `shm workspace <id> | move <id> <monitor> | special` — der Unterbefehl.
///
/// `<id>` ist die **Adresse** des Workspaces: eine Nummer („11"), ein Name
/// („Arbeit") oder „special:x". Benannte Workspaces haben keine Hyprland-ID,
/// deshalb ist das die verlaessliche Kennung.
fn workspace_command(args: &Args) -> Result<i32, String> {
    match args.rest.first().map(String::as_str) {
        None | Some("") => Err("shm workspace <id> | move <id> <monitor> | special".to_string()),
        Some("move") => {
            let address = args
                .rest
                .get(1)
                .cloned()
                .ok_or_else(|| "shm workspace move <id> <monitor>".to_string())?;
            let monitor = args
                .rest
                .get(2)
                .cloned()
                .ok_or_else(|| "shm workspace move <id> <monitor>".to_string())?;
            workspace_move(&address, &monitor)
        }
        Some("special") => workspace_special(),
        Some(id) => workspace_focus(id),
    }
}

/// `shm workspace <id>` — auf den Workspace wechseln.
fn workspace_focus(address: &str) -> Result<i32, String> {
    if let Some(client) = daemon_client() {
        client
            .focus_workspace(address)
            .map_err(|e| format!("shmd: {e}"))?;
        return Ok(0);
    }
    dispatch_local(address, None)
}

/// `shm workspace move <id> <monitor>` — zur Laufzeit verschieben.
///
/// Achtung Runtime-vs-Durable: dieser Wechsel wird von der Rollen-Synchronisation des
/// Daemons wieder zurueckgezogen. Haltbar ist nur `shm workspaces set <rolle> <ids>`.
fn workspace_move(address: &str, monitor: &str) -> Result<i32, String> {
    if let Some(client) = daemon_client() {
        client
            .move_workspace(address, monitor)
            .map_err(|e| format!("shmd: {e}"))?;
        println!("Workspace {address} auf {monitor} verschoben — der Daemon zieht ihn zurueck, solange die Rollen-Zuordnung gilt.");
        println!("Haltbar wird die Verschiebung erst ueber `shm workspaces set <rolle> <ids…>`.");
        return Ok(0);
    }
    dispatch_local(address, Some(monitor))
}

/// `shm workspace special` — den Special-Workspace des fokussierten Ausgangs umschalten.
fn workspace_special() -> Result<i32, String> {
    if let Some(client) = daemon_client() {
        client
            .toggle_special_workspace()
            .map_err(|e| format!("shmd: {e}"))?;
        return Ok(0);
    }
    dispatch_local("special", None)
}


/// Ein Lua-Call direkt ueber den IPC — ohne Daemon.
fn dispatch_local(address: &str, monitor: Option<&str>) -> Result<i32, String> {
    let ipc = Ipc::new()?;
    let call = match monitor {
        None if address == "special" => crate::workspaces::toggle_special_call(),
        None => crate::workspaces::focus_call(address),
        Some(monitor) => crate::workspaces::move_call(address, monitor),
    };
    let reply = ipc.dispatch(&call)?;
    if crate::workspaces::dispatch_failed(&reply) {
        return Err(reply.trim().to_string());
    }
    Ok(0)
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

fn status_via_daemon(client: &shm_dbus::Client, config: Option<&Config>) -> Result<i32, String> {
    let status = client.status().map_err(|e| format!("shmd: {e}"))?;
    let outputs = client.list_outputs().map_err(|e| format!("shmd: {e}"))?;
    let roles = config.map(|c| roles_from_outputs(c, &outputs));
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
        "{:<10} {:<11} {:>7} {:<11} {:>5} {:<12} {:<10} abweichung",
        "ausgang", "modus", "refresh", "position", "scale", "transform", "rolle"
    );
    for output in &outputs {
        let diff = daemon_diff(output);
        let role = match &roles {
            Some(roles) => role_note(
                roles.role_of(&output.name),
                config.map(|c| is_auto(c, output)).unwrap_or(false),
            ),
            None => "Rolle: -".to_string(),
        };
        println!(
            "{:<10} {:<11} {:>7.3} {:<11} {:>5.2} {:<12} {:<10} {}",
            output.name,
            output.current.mode,
            output.current.refresh,
            output.current.position,
            output.current.scale,
            output.current.transform,
            role,
            if diff.is_empty() {
                "–".to_string()
            } else {
                diff.join(", ")
            }
        );
    }
    Ok(0)
}

/// Felder, in denen Soll und Ist auseinanderlaufen — wie in der Textausgabe.
fn daemon_diff(output: &shm_dbus::Output) -> Vec<String> {
    let (desired, current) = (&output.desired, &output.current);
    let mut diff = Vec::new();
    if desired.enabled != current.enabled {
        diff.push("enabled".to_string());
    }
    if desired.mode != current.mode {
        diff.push("mode".to_string());
    }
    if (desired.refresh - current.refresh).abs() > 0.01 {
        diff.push("refresh".to_string());
    }
    if desired.position != current.position {
        diff.push("position".to_string());
    }
    if (desired.scale - current.scale).abs() > 0.001 {
        diff.push("scale".to_string());
    }
    if desired.transform != current.transform {
        diff.push("transform".to_string());
    }
    if desired.vrr != current.vrr {
        diff.push("vrr".to_string());
    }
    diff
}

fn state_json(path: &std::path::Path, state: Option<&StateFile>) -> serde_json::Value {
    serde_json::json!({
        "path": path.display().to_string(),
        "present": state.is_some(),
        "effective": state.and_then(|s| s.effective),
        "unix_seconds": state.map(|s| s.unix_seconds),
        "undo_available": state.map(|s| s.undo.is_some()).unwrap_or(false),
    })
}

/// A2: `shm status --json` — dieselben Werte wie die Textausgabe, Schluessel englisch.
fn daemon_status_json(
    status: &shm_dbus::Status,
    outputs: &[shm_dbus::Output],
    config: Option<&Config>,
    state: Option<&StateFile>,
    path: &std::path::Path,
    suspects: &[String],
) -> serde_json::Value {
    let roles = config.map(|c| roles_from_outputs(c, outputs));
    let outputs: Vec<serde_json::Value> = outputs
        .iter()
        .map(|output| {
            let rule = config.and_then(|c| {
                c.rule_for(&crate::config::HeadId {
                    name: output.name.clone(),
                    make: output.make.clone(),
                    model: output.model.clone(),
                    serial: output.serial.clone(),
                })
                .map(|r| r.identity())
            });
            serde_json::json!({
                "name": output.name,
                "identity": {
                    "make": output.make,
                    "model": output.model,
                    "serial": output.serial,
                },
                "rule": rule,
                "role": roles.as_ref().and_then(|r| r.role_of(&output.name)),
                "auto": config.map(|c| is_auto(c, output)).unwrap_or(false),
                "current": {
                    "enabled": output.current.enabled,
                    "mode": output.current.mode,
                    "refresh": output.current.refresh,
                    "position": output.current.position,
                    "scale": output.current.scale,
                    "transform": output.current.transform,
                    "vrr": output.current.vrr,
                },
                "desired": {
                    "enabled": output.desired.enabled,
                    "mode": output.desired.mode,
                    "refresh": output.desired.refresh,
                    "position": output.desired.position,
                    "scale": output.desired.scale,
                    "transform": output.desired.transform,
                    "vrr": output.desired.vrr,
                },
                "planned": daemon_diff(output),
            })
        })
        .collect();
    serde_json::json!({
        "source": "daemon",
        "manager": status.manager,
        "version": status.version,
        "first_manager": !status.other_manager,
        "lid_policy": status.lid_policy,
        "lid_only_without_external": status.lid_only_without_external,
        "outputs": outputs,
        "state": state_json(path, state),
        "suspected_managers": suspects,
    })
}

/// A2: `shm status --json` ohne Daemon — die Werte der direkten Textausgabe.
fn direct_status_json(
    protocol: (u32, u32),
    heads: &[crate::wlr::HeadView],
    monitors: &[crate::hypr::MonitorInfo],
    plan: &engine::Plan,
    state: Option<&StateFile>,
    path: &std::path::Path,
    suspects: &[String],
) -> serde_json::Value {
    let outputs: Vec<serde_json::Value> = heads
        .iter()
        .map(|head| {
            let current = monitors.iter().find(|m| m.name == head.name);
            let entry = plan.entries.iter().find(|e| e.head == head.name);
            serde_json::json!({
                "name": head.name,
                "identity": {
                    "make": head.make,
                    "model": head.model,
                    "serial": head.serial,
                },
                "rule": entry.and_then(|e| e.rule.clone()),
                "role": entry.and_then(|e| e.role.clone()),
                "auto": entry.map(|e| e.auto).unwrap_or(false),
                "current": {
                    "enabled": current.map(|m| !m.disabled).unwrap_or(false),
                    "mode": current.map(|m| format!("{}x{}", m.width, m.height)),
                    "refresh": current.map(|m| m.refresh_rate),
                    "position": current.map(|m| format!("{},{}", m.x, m.y)),
                    "scale": current.map(|m| m.scale),
                    "transform": current
                        .map(|m| engine::transform_name(m.transform)),
                    "vrr": current.map(|m| m.vrr),
                },
                "planned": entry.map(|e| e.unmet.clone()).unwrap_or_default(),
            })
        })
        .collect();
    serde_json::json!({
        "source": "direct",
        "protocol": {"offered": protocol.0, "bound": protocol.1},
        "first_manager": state.and_then(|s| s.effective),
        "outputs": outputs,
        "blocked": plan.blocked,
        "state": state_json(path, state),
        "suspected_managers": suspects,
    })
}

fn print_json(value: &serde_json::Value) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).map_err(|e| format!("JSON: {e}"))?
    );
    Ok(())
}

fn status(args: &Args) -> Result<i32, String> {
    let path = state_path(args);
    let state = StateFile::read(&path).ok();
    let suspects = engine::suspected_managers();
    if let Some(client) = daemon_client() {
        if args.json {
            let status = client.status().map_err(|e| format!("shmd: {e}"))?;
            let outputs = client.list_outputs().map_err(|e| format!("shmd: {e}"))?;
            let config = load_config(args).ok();
            print_json(&daemon_status_json(
                &status,
                &outputs,
                config.as_ref(),
                state.as_ref(),
                &path,
                &suspects,
            ))?;
            return Ok(0);
        }
        let config = load_config(args).ok();
        return status_via_daemon(&client, config.as_ref());
    }
    let config = load_config(args)?;
    let ipc = Ipc::new()?;
    let mut client = connect(args)?;
    client.refresh()?;
    let heads = client.heads();
    let monitors = ipc.monitors()?;
    let plan = engine::plan(&config, &heads, &monitors, lid_closed());
    let protocol = (client.offered_version(), client.bound_version());

    if args.json {
        print_json(&direct_status_json(
            protocol,
            &heads,
            &monitors,
            &plan,
            state.as_ref(),
            &path,
            &suspects,
        ))?;
        return Ok(0);
    }

    println!(
        "Protokoll: zwlr_output_manager_v1 angeboten={} gebunden={}",
        protocol.0, protocol.1
    );
    println!("Ausgaenge (Ist aus Hyprland-IPC):");
    for head in &heads {
        let current = monitors.iter().find(|m| m.name == head.name);
        let entry = plan.entries.iter().find(|e| e.head == head.name);
        let rule = entry.and_then(|e| e.rule.as_deref()).unwrap_or("(keine Regel)");
        let role = role_note(
            entry.and_then(|e| e.role.as_deref()),
            entry.map(|e| e.auto).unwrap_or(false),
        );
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
                "  {:<12} {}x{}@{:.3}Hz pos {},{} scale {} transform {} vrr {} — {identity} — Regel: {rule} — {role}",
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
            None => println!(
                "  {:<12} ausgeschaltet — {identity} — Regel: {rule} — {role}",
                head.name
            ),
        }
    }
    println!("Geplant:");
    if let Some(reason) = &plan.blocked {
        println!("  nichts angewendet — {reason}");
    } else if plan.needs_apply() {
        for entry in plan.entries.iter().filter(|e| !e.unmet.is_empty()) {
            println!("  {}: {}", entry.head, entry.unmet.join("; "));
        }
    } else {
        println!("  nichts zu tun — alle Regeln stimmen mit dem Ist-Zustand ueberein");
    }

    match &state {
        Some(state) => println!(
            "Zustand: {} (effective={:?}, geschrieben {})",
            path.display(),
            state.effective,
            state.unix_seconds
        ),
        None => println!("Zustand: {} — noch nicht geschrieben", path.display()),
    }
    if !suspects.is_empty() {
        println!("Hinweis: laufende Prozesse mit wlr-output-management: {}", suspects.join(", "));
    }
    Ok(0)
}

fn apply(args: &Args) -> Result<i32, String> {
    if !args.dry_run
        && let Some(client) = daemon_client()
    {
        // C: das Ergebnis des Daemons durchreichen — nichts wird als Erfolg gemeldet,
        // was der Daemon nicht bestaetigt hat.
        return match client.apply() {
            Ok(applied) => {
                print_daemon_apply(applied);
                Ok(0)
            }
            Err(e) => {
                eprintln!("shm: shmd hat nicht angewendet: {e}");
                Ok(1)
            }
        };
    }
    let config = load_config(args)?;
    let ipc = Ipc::new()?;
    let mut client = connect(args)?;
    let effective = selfcheck(args, &mut client, &ipc, &config)?;

    if args.dry_run {
        client.refresh()?;
        let heads = client.heads();
        let monitors = ipc.monitors()?;
        let plan = engine::plan(&config, &heads, &monitors, lid_closed());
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
        if let Some(reason) = &plan.blocked {
            eprintln!("shm: Plan nicht angewendet — {reason}");
            return Ok(1);
        }
        return Ok(0);
    }

    let reconcile = match engine::reconcile(
        &mut client,
        &ipc,
        &config,
        &state_path(args),
        effective,
        lid_closed(),
    ) {
        Ok(reconcile) => reconcile,
        Err(e) => {
            // Eine Aenderung kam nicht an — das ist kein Aufruffehler.
            eprintln!("shm: {e}");
            return Ok(1);
        }
    };
    println!("Regeln gegen Ist-Zustand:");
    print_plan(&reconcile);
    // Die Workspace-Zuordnung gehoert zum Anwenden: sie wird nur geschrieben, wenn sie
    // sich aendert. Sie haengt nicht am Anwenden der Ausgangseigenschaften.
    if !config.arrange.rescue() {
        let targets = roles::workspace_targets(&config, &reconcile.plan.roles);
        match roles::sync_workspaces(&ipc, &targets) {
            Ok(report) => {
                if report.changed() {
                    println!(
                        "Workspace-Zuordnung: {} Regeln geschrieben, {} Workspaces verschoben",
                        report.written.len(),
                        report.moved.len()
                    );
                }
            }
            Err(e) => {
                eprintln!("shm: Workspace-Zuordnung: {e}");
                return Ok(1);
            }
        }
    }
    if let Some(reason) = &reconcile.plan.blocked {
        eprintln!("shm: Plan nicht angewendet — {reason}");
        return Ok(1);
    }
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

/// C: nicht „angewendet" melden, wenn der Daemon nichts anzuwenden hatte.
fn print_daemon_apply(applied: bool) {
    if applied {
        println!("Regeln angewendet (ueber shmd)");
    } else {
        println!("Nichts angewendet — die Regeln stimmen mit dem Ist-Zustand ueberein (ueber shmd)");
    }
}

fn reload(args: &Args) -> Result<i32, String> {
    if let Some(client) = daemon_client() {
        return match client.reload() {
            Ok(applied) => {
                print_daemon_apply(applied);
                Ok(0)
            }
            Err(e) => {
                eprintln!("shm: shmd hat nicht angewendet: {e}");
                Ok(1)
            }
        };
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
        // C: auch hier das Ergebnis des Daemons durchreichen.
        return match client.set_output(&name, &patch_from_rule(&rule)) {
            Ok(()) => {
                println!("Setze einmalig (Config bleibt unveraendert): {name}");
                Ok(0)
            }
            Err(shm_dbus::Error::NoSuchOutput(detail)) => {
                eprintln!("shm: {detail}");
                Ok(2)
            }
            Err(e) => {
                eprintln!("shm: shmd hat nicht gesetzt: {e}");
                Ok(1)
            }
        };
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

    let config = Config::load(&config_path(args)).unwrap_or_else(|e| {
        eprintln!("shm: Config nicht geladen ({e}) — Zustand ohne Regelbezug");
        Config::default()
    });
    let path = state_path(args);
    let monitors = ipc.monitors()?;
    let previous = StateFile::read(&path).ok();
    let snapshot =
        engine::snapshot_before(&heads, &monitors, &config, None, &changes, &path)?;
    println!("Setze einmalig (Config bleibt unveraendert): {name}");
    let outcome = engine::apply_changes(&mut client, &ipc, &changes)?;

    let monitors = ipc.monitors()?;
    let wants_off = rule.enabled == Some(false);
    let mut state = engine::build_state(
        &client.heads(),
        &monitors,
        &config,
        None,
        engine::good_by(Some(&outcome), &|target: &str| wants_off && target == name),
    );
    engine::keep_good(previous.as_ref(), &mut state);
    state.undo = Some(snapshot);
    state.write(&path)?;

    match print_outcome(&outcome) {
        Ok(()) => Ok(0),
        Err(e) => {
            eprintln!("shm: {e}");
            Ok(1)
        }
    }
}

/// A3: die letzte angewendete Aenderung zuruecknehmen.
fn undo(args: &Args) -> Result<i32, String> {
    let path = state_path(args);
    // Ohne Schnappschuss ist das ein Aufruffehler — klar melden, bevor etwas angefasst wird.
    match StateFile::read(&path) {
        Ok(state) if state.undo.is_some() => {}
        Ok(_) => {
            eprintln!(
                "shm: kein Schnappschuss in {} — es wurde nichts angewendet, was sich \
                 zuruecknehmen laesst",
                path.display()
            );
            return Ok(2);
        }
        Err(e) => {
            eprintln!("shm: {e}");
            return Ok(2);
        }
    }

    if let Some(client) = daemon_client() {
        return match client.undo() {
            Ok(restored) => {
                print_restored(&restored);
                Ok(0)
            }
            Err(shm_dbus::Error::NoUndo(detail)) => {
                eprintln!("shm: {detail}");
                Ok(2)
            }
            Err(e) => {
                eprintln!("shm: Zuruecknehmen nicht angekommen: {e}");
                Ok(1)
            }
        };
    }

    let config = load_config(args)?;
    let ipc = Ipc::new()?;
    let mut client = connect(args)?;
    match engine::undo(&mut client, &ipc, &config, &path, None) {
        Ok(Some(report)) => {
            if report.restored.is_empty() {
                eprintln!(
                    "shm: kein Ausgang des Schnappschusses ist angeschlossen — nichts \
                     zurueckgenommen (Schnappschuss verbraucht)"
                );
                return Ok(2);
            }
            print_restored(&report.restored);
            if report.unmet.is_empty() {
                println!("Verifikation: alle Aenderungen sind angekommen");
                return Ok(0);
            }
            println!("Verifikation: NICHT angekommen");
            for (head, items) in &report.unmet {
                println!("  {head}: {}", items.join("; "));
            }
            Ok(1)
        }
        Ok(None) => {
            eprintln!("shm: kein Schnappschuss vorhanden — es wurde nichts angewendet");
            Ok(2)
        }
        Err(e) => {
            eprintln!("shm: {e}");
            Ok(1)
        }
    }
}

fn print_restored(restored: &[String]) {
    println!("Zurueckgenommen:");
    for line in restored {
        println!("  {line}");
    }
}

/// R1: setzt `[arrange] layout` in der Config, ohne den Rest der Datei anzufassen.
/// Fehlt die Datei, entsteht eine minimale Config — der Rettungsmodus soll auch helfen,
/// wenn die Config das Problem ist.
fn set_layout(path: &std::path::Path, layout: &str) -> Result<(), String> {
    // Blocker e: unter der Schreibsperre lesen, editieren, validieren, schreiben —
    // dieselbe Sperre wie shmd-SetRole und `shm workspaces set`.
    let path = path.to_path_buf();
    crate::config_edit::with_config_lock(&path, |text| {
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        let entry = format!("layout = \"{layout}\"");
        match lines.iter().position(|line| line.trim() == "[arrange]") {
            None => {
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                lines.push("[arrange]".to_string());
                lines.push(entry);
            }
            Some(start) => {
                let end = lines[start + 1..]
                    .iter()
                    .position(|line| line.trim_start().starts_with('['))
                    .map(|offset| start + 1 + offset)
                    .unwrap_or(lines.len());
                match lines[start + 1..end]
                    .iter()
                    .position(|line| is_layout_line(line))
                {
                    Some(offset) => lines[start + 1 + offset] = entry,
                    None => lines.insert(start + 1, entry),
                }
            }
        }
        let mut out = lines.join("\n");
        out.push('\n');
        Ok(out)
    })
}

/// Gehoert die Zeile zum Schluessel `layout`? (`layout_shift = …` gehoert nicht dazu.)
fn is_layout_line(line: &str) -> bool {
    line.split_once('=')
        .map(|(key, _)| key.trim() == "layout")
        .unwrap_or(false)
}

/// R1: Rettungsmodus — jeder angeschlossene Ausgang aktiv, bevorzugter Modus, Scale 1,
/// nebeneinander ab 0,0. Der Zustand wird haltbar gemacht (`[arrange] layout = "rescue"`),
/// damit die Regel-Engine ihn beim naechsten Ereignis nicht zurueckdreht. Angewendet wird
/// ueber `shmd`, wenn er laeuft, sonst direkt; verifiziert wird immer ueber das IPC.
fn rescue(args: &Args) -> Result<i32, String> {
    let path = config_path(args);
    set_layout(&path, "rescue")?;
    let ipc = Ipc::new()?;
    // Nur lesen: ein zweiter Manager aendert nichts, die Heads liefern aber die Zielgroessen.
    let mut client = connect(args)?;
    client.refresh()?;
    let heads = client.heads();
    let before = ipc.monitors_all()?;
    let target = engine::rescue_changes(&heads, &before);

    let source = match daemon_client() {
        Some(daemon) => {
            if args.config.is_some() {
                eprintln!(
                    "shm: WARNUNG: shmd liest seine eigene Config — {} wurde geschrieben, \
                     angewendet wird ueber shmd",
                    path.display()
                );
            }
            // Die Protokollantwort ist kein Erfolgsbeleg (Hyprland schickt im
            // verschachtelten Betrieb keine) — entschieden wird ueber das IPC.
            if let Err(e) = daemon.reload() {
                eprintln!("shm: shmd meldete einen Fehler: {e}");
            }
            "daemon"
        }
        None => {
            let config = load_config(args)?;
            if let Err(e) = engine::reconcile(
                &mut client,
                &ipc,
                &config,
                &state_path(args),
                None,
                false,
            ) {
                eprintln!("shm: {e}");
            }
            "direct"
        }
    };

    let connected = ipc.monitors_all()?;
    let deviations = engine::rescue_deviations(&connected);
    if args.json {
        print_json(&rescue_json(source, &path, &connected, &target, &deviations))?;
    } else {
        println!(
            "Rettungsmodus ({source}): alle Ausgaenge an, preferred, Scale 1, nebeneinander"
        );
        println!("Config: {} — [arrange] layout = \"rescue\"", path.display());
        for monitor in connected.iter().filter(|m| !engine::is_fallback(&m.name)) {
            let goal = target.get(&monitor.name);
            println!(
                "  {:<12} {}x{}@{:.3}Hz pos {},{} scale {} transform {} — Ziel: pos {},{} scale {}",
                monitor.name,
                monitor.width,
                monitor.height,
                monitor.refresh_rate,
                monitor.x,
                monitor.y,
                monitor.scale,
                engine::transform_name(monitor.transform),
                goal.and_then(|c| c.position).map(|p| p.0).unwrap_or(monitor.x),
                goal.and_then(|c| c.position).map(|p| p.1).unwrap_or(monitor.y),
                goal.and_then(|c| c.scale).unwrap_or(monitor.scale),
            );
        }
        if deviations.is_empty() {
            println!("Verifikation: alle Ausgaenge aktiv, Scale 1, kein Ueberlappen");
        } else {
            println!("Verifikation: NICHT erreicht");
            for deviation in &deviations {
                println!("  {deviation}");
            }
        }
    }
    Ok(i32::from(!deviations.is_empty()))
}

/// R1: `shm rescue --json` — Ausgaenge, Zielwerte und Abweichung.
fn rescue_json(
    source: &str,
    path: &std::path::Path,
    connected: &[crate::hypr::MonitorInfo],
    target: &HashMap<String, crate::wlr::HeadChange>,
    deviations: &[String],
) -> serde_json::Value {
    let outputs: Vec<serde_json::Value> = connected
        .iter()
        .filter(|m| !engine::is_fallback(&m.name))
        .map(|m| {
            let goal = target.get(&m.name);
            serde_json::json!({
                "name": m.name,
                "current": {
                    "enabled": !m.disabled,
                    "mode": format!("{}x{}", m.width, m.height),
                    "refresh": m.refresh_rate,
                    "position": format!("{},{}", m.x, m.y),
                    "scale": m.scale,
                    "transform": engine::transform_name(m.transform),
                },
                "target": {
                    "enabled": goal.and_then(|c| c.enabled),
                    "mode": goal.map(|_| "preferred"),
                    "scale": goal.and_then(|c| c.scale),
                    "position": goal
                        .and_then(|c| c.position)
                        .map(|(x, y)| format!("{x},{y}")),
                    "transform": goal.map(|_| "unveraendert"),
                },
            })
        })
        .collect();
    serde_json::json!({
        "source": source,
        "config": path.display().to_string(),
        "outputs": outputs,
        "deviations": deviations,
        "verified": deviations.is_empty(),
    })
}

/// A4: warum ein Ausgang so behandelt wird.
fn explain(args: &Args) -> Result<i32, String> {
    let Some(name) = args.rest.first() else {
        return Err("explain braucht <ausgang>".to_string());
    };
    let config = load_config(args)?;
    let ipc = Ipc::new()?;
    let mut client = connect(args)?;
    client.refresh()?;
    let heads = client.heads();
    let Some(head) = heads.iter().find(|h| h.name == *name) else {
        let known: Vec<&str> = heads.iter().map(|h| h.name.as_str()).collect();
        return Err(format!(
            "Ausgang {name:?} nicht gefunden — vorhanden: {}",
            known.join(", ")
        ));
    };
    let monitors = ipc.monitors()?;
    let external_active = monitors
        .iter()
        .any(|m| !m.disabled && !engine::is_internal(&m.name));
    let explanation = engine::explain(&config, head, external_active);
    let roles = roles::assign(&config, &engine::candidates(&heads, &monitors));

    println!(
        "Ausgang {} — intern: {}",
        explanation.head,
        if explanation.internal { "ja" } else { "nein" }
    );
    println!(
        "Rolle: {}{}",
        roles.role_of(name).unwrap_or("—"),
        if roles.is_auto(name) {
            " (automatisch platziert)"
        } else {
            ""
        }
    );
    match &explanation.rule {
        Some((number, identity)) => {
            println!("Regel {number} gewinnt ({identity}) — die erste passende Regel gewinnt");
            println!("Verglichene Identitaetsfelder:");
            for field in &explanation.compared {
                println!(
                    "  {}: Regel '{}' == Ausgang '{}'",
                    field.field, field.rule, field.head
                );
            }
        }
        None => {
            println!("Regel: keine");
            if explanation.rejected.is_empty() {
                println!("  Die Config enthaelt keine Regel.");
            } else {
                println!("Gepruefte Regeln:");
                for rejected in &explanation.rejected {
                    let detail: Vec<String> = rejected
                        .mismatches
                        .iter()
                        .map(|f| {
                            format!("{}: Ausgang '{}' != Regel '{}'", f.field, f.head, f.rule)
                        })
                        .collect();
                    println!(
                        "  Regel {} ({}): {}",
                        rejected.number,
                        rejected.identity,
                        detail.join("; ")
                    );
                }
            }
        }
    }
    println!("{}", explanation.lid);
    Ok(0)
}

/// `versions.toml` aus dem Repo — die Version, gegen die zuletzt geprueft wurde.
const VERSIONS_TOML: &str = include_str!("../versions.toml");

/// Die Hyprland-Version, gegen die `versions.toml` zuletzt geprueft hat.
fn expected_hyprland() -> Option<String> {
    let value: toml::Value = toml::from_str(VERSIONS_TOML).ok()?;
    Some(
        value
            .get("hyprland")?
            .get("upstream_tag")?
            .as_str()?
            .trim_start_matches('v')
            .to_string(),
    )
}

/// Die Version aus der ersten Zeile von `hyprctl version`.
fn hyprland_version(text: &str) -> Option<String> {
    text.lines()
        .next()?
        .split_whitespace()
        .nth(1)
        .map(|v| v.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    pub fn as_str(&self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub id: &'static str,
    pub level: Level,
    pub reason: String,
}

fn worst(levels: &[Level]) -> Level {
    if levels.contains(&Level::Fail) {
        Level::Fail
    } else if levels.contains(&Level::Warn) {
        Level::Warn
    } else {
        Level::Ok
    }
}

fn check_daemon(daemon: Option<&shm_dbus::Status>, suspects: &[String]) -> Check {
    let running = suspects.iter().any(|s| s.starts_with("shmd "));
    match daemon {
        None => Check {
            id: "daemon",
            level: Level::Fail,
            reason: format!(
                "shmd antwortet nicht auf org.hyprland.SmartMonitors1{}",
                if running {
                    " — ein shmd-Prozess laeuft, ist aber nicht erreichbar"
                } else {
                    ""
                }
            ),
        },
        Some(status) if status.other_manager => Check {
            id: "daemon",
            level: Level::Fail,
            reason: format!(
                "shmd {} laeuft, aber ein anderer Client haelt die Eintraege — Anwenden \
                 bleibt wirkungslos",
                status.version
            ),
        },
        Some(status) => Check {
            id: "daemon",
            level: Level::Ok,
            reason: format!(
                "shmd {} laeuft und ist einziger Ausgangs-Client",
                status.version
            ),
        },
    }
}

fn check_foreign_managers(suspects: &[String]) -> Check {
    let foreign: Vec<&String> = suspects.iter().filter(|s| !s.starts_with("shmd ")).collect();
    if foreign.is_empty() {
        Check {
            id: "foreign-managers",
            level: Level::Ok,
            reason: "kein kanshi, wlr-randr oder wayland-displays laeuft".to_string(),
        }
    } else {
        Check {
            id: "foreign-managers",
            level: Level::Fail,
            reason: format!(
                "andere wlr-output-management-Clients laufen: {}",
                foreign
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

fn check_config(config: &Result<Config, String>) -> Check {
    match config {
        Ok(config) => Check {
            id: "config",
            level: Level::Ok,
            reason: format!(
                "{} Regeln, jede mit mindestens einer Identitaet",
                config.output.len()
            ),
        },
        Err(e) => Check {
            id: "config",
            level: Level::Fail,
            reason: e.clone(),
        },
    }
}

fn check_inhibitor(inhibitors: &Result<Vec<lid::Inhibitor>, String>) -> Check {
    match inhibitors {
        Ok(list) if lid::lid_inhibitor_held(list) => Check {
            id: "lid-inhibitor",
            level: Level::Ok,
            reason: "handle-lid-switch ist blockiert — logind behandelt den Deckel nicht selbst"
                .to_string(),
        },
        Ok(_) => Check {
            id: "lid-inhibitor",
            level: Level::Warn,
            reason: "kein blockierender handle-lid-switch-Inhibitor — logind behandelt den \
                     Deckel selbst"
                .to_string(),
        },
        Err(e) => Check {
            id: "lid-inhibitor",
            level: Level::Warn,
            reason: format!("logind nicht erreichbar: {e}"),
        },
    }
}

fn check_runtime(
    runtime_dir: Option<&std::path::Path>,
    ipc: &Result<(), String>,
    state: &Result<Option<StateFile>, String>,
) -> Check {
    let mut levels = Vec::new();
    let mut parts = Vec::new();
    match runtime_dir {
        Some(dir) if dir.is_dir() => {
            levels.push(Level::Ok);
            parts.push(format!("XDG_RUNTIME_DIR {}", dir.display()));
        }
        Some(dir) => {
            levels.push(Level::Fail);
            parts.push(format!("XDG_RUNTIME_DIR {} existiert nicht", dir.display()));
        }
        None => {
            levels.push(Level::Fail);
            parts.push("XDG_RUNTIME_DIR ist nicht gesetzt".to_string());
        }
    }
    match ipc {
        Ok(()) => {
            levels.push(Level::Ok);
            parts.push("Hyprland-IPC-Socket erreichbar".to_string());
        }
        Err(e) => {
            levels.push(Level::Fail);
            parts.push(format!("Hyprland-IPC-Socket nicht erreichbar: {e}"));
        }
    }
    match state {
        Ok(Some(_)) => {
            levels.push(Level::Ok);
            parts.push("Zustandsdatei lesbar".to_string());
        }
        Ok(None) => {
            levels.push(Level::Warn);
            parts.push("Zustandsdatei noch nicht geschrieben".to_string());
        }
        Err(e) => {
            levels.push(Level::Fail);
            parts.push(format!("Zustandsdatei unlesbar: {e}"));
        }
    }
    Check {
        id: "runtime",
        level: worst(&levels),
        reason: parts.join("; "),
    }
}

fn check_hyprland(raw: &Result<String, String>, expected: Option<&str>) -> Check {
    let running = match raw {
        Err(e) => {
            return Check {
                id: "hyprland",
                level: Level::Fail,
                reason: format!("Version nicht lesbar: {e}"),
            };
        }
        Ok(text) => match hyprland_version(text) {
            Some(version) => version,
            None => {
                return Check {
                    id: "hyprland",
                    level: Level::Warn,
                    reason: format!(
                        "Version nicht erkennbar: {:?}",
                        text.lines().next().unwrap_or_default()
                    ),
                };
            }
        },
    };
    match expected {
        None => Check {
            id: "hyprland",
            level: Level::Warn,
            reason: format!("laeuft {running} — versions.toml nennt keine Hyprland-Version"),
        },
        Some(expected) if expected == running => Check {
            id: "hyprland",
            level: Level::Ok,
            reason: format!("laeuft {running} — geprueft gegen {expected}"),
        },
        Some(expected) => Check {
            id: "hyprland",
            level: Level::Warn,
            reason: format!(
                "laeuft {running}, versions.toml wurde gegen {expected} geprueft — Vertrag \
                 nachpruefen"
            ),
        },
    }
}

/// Exit-Code von `shm doctor`: 0 ohne `fail`, 1 mit mindestens einem `fail`.
fn doctor_exit(checks: &[Check]) -> i32 {
    i32::from(checks.iter().any(|c| c.level == Level::Fail))
}

fn doctor_json(checks: &[Check]) -> serde_json::Value {
    serde_json::json!({
        "checks": checks
            .iter()
            .map(|c| serde_json::json!({
                "id": c.id,
                "status": c.level.as_str(),
                "reason": c.reason,
            }))
            .collect::<Vec<_>>(),
        "failed": checks.iter().filter(|c| c.level == Level::Fail).count(),
    })
}

/// A1: Sammelpruefung — Daemon, fremde Manager, Config, Inhibitor, Pfade, Hyprland-Version.
fn doctor(args: &Args) -> Result<i32, String> {
    let daemon = daemon_client().and_then(|client| client.status().ok());
    let suspects = engine::suspected_managers();
    let config = load_config(args);
    let path = state_path(args);
    let state = if path.exists() {
        StateFile::read(&path).map(Some)
    } else {
        Ok(None)
    };
    let ipc = Ipc::new();
    let version = match &ipc {
        Ok(ipc) => ipc.version(),
        Err(e) => Err(e.clone()),
    };
    let ipc_reachable = ipc.as_ref().map(|_| ()).map_err(Clone::clone);
    let inhibitors = lid::list_inhibitors().map_err(|e| e.to_string());
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);

    let checks = vec![
        check_daemon(daemon.as_ref(), &suspects),
        check_foreign_managers(&suspects),
        check_config(&config),
        check_inhibitor(&inhibitors),
        check_runtime(runtime_dir.as_deref(), &ipc_reachable, &state),
        check_hyprland(&version, expected_hyprland().as_deref()),
    ];

    if args.json {
        print_json(&doctor_json(&checks))?;
    } else {
        for check in &checks {
            println!("{:<5} {:<17} {}", check.level.as_str(), check.id, check.reason);
        }
    }
    Ok(doctor_exit(&checks))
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

    #[test]
    fn json_flag_and_new_commands_parse() {
        assert!(parse_args(&["status", "--json"]).unwrap().json);
        assert!(parse_args(&["doctor", "--json"]).unwrap().json);
        assert_eq!(parse_args(&["undo"]).unwrap().cmd, "undo");
        let explain = parse_args(&["explain", "DP-5"]).unwrap();
        assert_eq!(explain.cmd, "explain");
        assert_eq!(explain.rest, vec!["DP-5"]);
    }

    fn head(name: &str) -> crate::wlr::HeadView {
        crate::wlr::HeadView {
            name: name.into(),
            description: String::new(),
            make: "LG Electronics".into(),
            model: "22EA63".into(),
            serial: "0x01010101".into(),
            enabled: true,
            position: (0, 0),
            transform: 1,
            scale: 1.0,
            vrr: false,
            current_mode: None,
            modes: vec![],
        }
    }

    fn monitor(name: &str, x: i32, y: i32) -> crate::hypr::MonitorInfo {
        serde_json::from_str(&format!(
            r#"{{"id":1,"name":"{name}","width":1920,"height":1080,"refreshRate":60.0,
                 "x":{x},"y":{y},"transform":1,"scale":1.0,"disabled":false,"vrr":false}}"#
        ))
        .unwrap()
    }

    /// A2: das JSON traegt dieselben Werte wie die Textausgabe.
    #[test]
    fn status_json_carries_the_values_of_the_text_output() {
        let config = Config::parse(
            "[[output]]\nmake = \"LG Electronics\"\nposition = [100, 0]\n",
            std::path::Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let heads = vec![head("DP-5")];
        let monitors = vec![monitor("DP-5", 5, 7)];
        let plan = engine::plan(&config, &heads, &monitors, false);
        let json = direct_status_json(
            (4, 4),
            &heads,
            &monitors,
            &plan,
            None,
            std::path::Path::new("/tmp/state.json"),
            &[],
        );

        let output = &json["outputs"][0];
        assert_eq!(output["name"], "DP-5");
        assert_eq!(output["rule"], "make=LG Electronics");
        // Die Textausgabe druckt "1920x1080@60.000Hz pos 0,0 scale 1 transform 90 vrr aus".
        assert_eq!(output["current"]["mode"], "1920x1080");
        assert_eq!(output["current"]["refresh"], 60.0);
        assert_eq!(output["current"]["position"], "5,7");
        assert_eq!(output["current"]["transform"], "90");
        assert_eq!(output["current"]["enabled"], true);
        // "Geplant: DP-5: position 5,7 -> 0,0" (layout_shift zieht nach 0,0)
        assert_eq!(
            output["planned"][0],
            plan.entries[0].unmet[0].clone(),
            "JSON und Text nennen dieselbe Abweichung"
        );
        assert_eq!(json["state"]["present"], false);
        assert_eq!(json["first_manager"], serde_json::Value::Null);
    }

    /// A2: ein gesperrter Plan (B2) steht im JSON.
    #[test]
    fn status_json_reports_a_blocked_plan() {
        let config = Config::parse(
            "[[output]]\nname = \"DP-5\"\nenabled = false\n",
            std::path::Path::new("/tmp/t.toml"),
        )
        .unwrap();
        let mut dp = head("DP-5");
        dp.make = String::new();
        dp.model = String::new();
        dp.serial = String::new();
        let plan = engine::plan(&config, &[dp.clone()], &[monitor("DP-5", 0, 0)], false);
        let json = direct_status_json(
            (4, 4),
            &[dp],
            &[monitor("DP-5", 0, 0)],
            &plan,
            None,
            std::path::Path::new("/tmp/state.json"),
            &[],
        );
        assert!(
            json["blocked"].as_str().unwrap().contains("nie alles aus"),
            "{json}"
        );
    }

    /// A1: Exit-Code und JSON-Form von `shm doctor`.
    #[test]
    fn doctor_exit_code_follows_the_worst_check() {
        let ok = Check {
            id: "daemon",
            level: Level::Ok,
            reason: "laeuft".into(),
        };
        let warn = Check {
            id: "config",
            level: Level::Warn,
            reason: "naja".into(),
        };
        let fail = Check {
            id: "daemon",
            level: Level::Fail,
            reason: "weg".into(),
        };
        assert_eq!(doctor_exit(&[ok.clone(), warn.clone()]), 0);
        assert_eq!(doctor_exit(&[ok.clone(), fail.clone()]), 1);
        assert_eq!(doctor_exit(std::slice::from_ref(&fail)), 1);

        let json = doctor_json(&[ok, warn, fail]);
        assert_eq!(json["failed"], 1);
        assert_eq!(json["checks"].as_array().unwrap().len(), 3);
        assert_eq!(json["checks"][2]["id"], "daemon");
        assert_eq!(json["checks"][2]["status"], "fail");
        // jq-pruefbar: valides JSON mit englischen Schluesseln.
        let text = serde_json::to_string(&json).unwrap();
        let back: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(back, json);
    }

    #[test]
    fn doctor_checks_report_the_daemon_and_foreign_managers() {
        let running = shm_dbus::Status {
            manager: "shmd".into(),
            other_manager: false,
            version: "0.3.0".into(),
            lid_policy: "suspend".into(),
            lid_only_without_external: true,
            workspaces_enabled: false,
        };
        let healthy = check_daemon(Some(&running), &["shmd (PID 1)".to_string()]);
        assert_eq!(healthy.level, Level::Ok);

        let foreign = shm_dbus::Status {
            other_manager: true,
            ..running.clone()
        };
        assert_eq!(check_daemon(Some(&foreign), &[]).level, Level::Fail);
        assert_eq!(check_daemon(None, &[]).level, Level::Fail);
        assert_eq!(
            check_foreign_managers(&["shmd (PID 1)".to_string()]).level,
            Level::Ok,
            "der eigene Daemon ist kein fremder Manager"
        );
        assert_eq!(
            check_foreign_managers(&["kanshi (PID 7)".to_string()]).level,
            Level::Fail
        );
    }

    #[test]
    fn doctor_config_and_hyprland_checks() {
        let good = Config::parse(
            "[[output]]\nmake = \"LG\"\n",
            std::path::Path::new("/tmp/t.toml"),
        );
        assert_eq!(check_config(&good).level, Level::Ok);
        let bad = Config::parse(
            "[[output]]\nenabled = false\n",
            std::path::Path::new("/tmp/t.toml"),
        );
        assert_eq!(check_config(&bad).level, Level::Fail);

        let text = "Hyprland 0.57.2 built from branch v0.57.2\nDate: …".to_string();
        assert_eq!(hyprland_version(&text).as_deref(), Some("0.57.2"));
        assert_eq!(check_hyprland(&Ok(text.clone()), Some("0.57.2")).level, Level::Ok);
        assert_eq!(check_hyprland(&Ok(text), Some("0.58.0")).level, Level::Warn);
        assert_eq!(check_hyprland(&Err("kein Socket".into()), None).level, Level::Fail);
    }

    #[test]
    fn doctor_runtime_check_reports_the_missing_pieces() {
        let dir = std::env::temp_dir();
        let ok = check_runtime(Some(&dir), &Ok(()), &Ok(None));
        assert_eq!(ok.level, Level::Warn, "Zustandsdatei fehlt nur als Warnung");

        let missing_dir = check_runtime(
            Some(std::path::Path::new("/gibt/es/nicht")),
            &Ok(()),
            &Ok(None),
        );
        assert_eq!(missing_dir.level, Level::Fail);
        assert_eq!(
            check_runtime(Some(&dir), &Err("kein Socket".into()), &Ok(None)).level,
            Level::Fail
        );
        assert_eq!(check_runtime(None, &Ok(()), &Ok(None)).level, Level::Fail);
    }

    #[test]
    fn doctor_inhibitor_check_reads_the_logind_answer() {
        let held = vec![lid::Inhibitor {
            what: "handle-lid-switch".into(),
            who: "shmd".into(),
            why: "…".into(),
            mode: "block".into(),
            uid: 1000,
        }];
        assert_eq!(check_inhibitor(&Ok(held)).level, Level::Ok);
        assert_eq!(check_inhibitor(&Ok(vec![])).level, Level::Warn);
        assert_eq!(check_inhibitor(&Err("kein Bus".into())).level, Level::Warn);
    }

    /// R1: `[arrange] layout` wird gesetzt, ohne den Rest der Config anzufassen.
    #[test]
    fn set_layout_writes_the_arrange_section_only() {
        let dir = std::env::temp_dir().join(format!("shm-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        // Ohne [arrange]: der Abschnitt wird angehaengt.
        std::fs::write(&path, "[[output]]\nname = \"DP-5\"\n").unwrap();
        set_layout(&path, "rescue").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[[output]]\nname = \"DP-5\""), "{text}");
        assert!(text.contains("[arrange]\nlayout = \"rescue\""), "{text}");

        // Vorhandenes Layout wird ersetzt.
        std::fs::write(
            &path,
            "[arrange]\nlayout = \"internal\"\n\n[[output]]\nname = \"DP-5\"\n",
        )
        .unwrap();
        set_layout(&path, "rescue").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("layout = \"rescue\""), "{text}");
        assert!(!text.contains("internal"), "{text}");

        // [arrange] ohne Layout: die Zeile kommt direkt unter die Kopfzeile.
        std::fs::write(&path, "[arrange]\n\n[[output]]\nname = \"DP-5\"\n").unwrap();
        set_layout(&path, "rescue").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[arrange]\nlayout = \"rescue\""), "{text}");

        // Fehlende Datei: eine minimale Config entsteht.
        let missing = dir.join("neu.toml");
        set_layout(&missing, "rescue").unwrap();
        assert_eq!(
            std::fs::read_to_string(&missing).unwrap(),
            "[arrange]\nlayout = \"rescue\"\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspaces_set_role_writes_the_full_map_on_first_set() {
        let dir = std::env::temp_dir().join(format!("shm-wsset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        // Ohne [workspaces]: die ganze Map wird geschrieben (Blocker d).
        std::fs::write(&path, "[[output]]\nname = \"DP-5\"\n").unwrap();
        workspaces_set_role("left", &[11, 12], Some(path.clone())).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[workspaces]"), "{text}");
        assert!(text.contains("left = [11, 12]"), "{text}");
        // Die uebrigen Rollen der Vorgabe stehen dabei.
        assert!(text.contains("main = [1, 2, 3, 4, 5, 6, 7, 8, 9]"), "{text}");
        assert!(text.contains("right = [21, 22, 23]"), "{text}");
        assert!(text.contains("internal = [31, 32, 33]"), "{text}");

        // Vorhandene Rollen bleiben erhalten; nur die genannte Rolle aendert sich.
        workspaces_set_role("left", &[13], Some(path.clone())).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("left = [13]"), "{text}");
        assert!(text.contains("main = [1, 2, 3, 4, 5, 6, 7, 8, 9]"), "{text}");

        // Ein Optionsfeld ist kein Rollenname (Blocker d).
        let err = workspaces_set_role("enabled", &[1], Some(path.clone())).unwrap_err();
        assert!(err.contains("Optionsfeld"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
