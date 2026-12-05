//! M0-Spike auf der Bibliothek: Heads auflisten und eine Aenderung anwenden,
//! beobachten und sofort zuruecknehmen. Die Befehle aus `M0-BERICHT.md` bleiben
//! damit reproduzierbar.

use std::collections::HashMap;
use std::time::Duration;

use shm::config::Transform;
use shm::engine;
use shm::hypr::Ipc;
use shm::wlr::{Client, HeadChange};

fn usage() -> &'static str {
    "\
shm-spike — M0-Spike

  shm-spike list [--bind-version N] [--verbose]
  shm-spike probe --head NAME (--pos X,Y | --transform T | --scale S | --disable)
                  [--hold-ms N] [--bind-version N] [--verbose]

`probe` wendet eine Aenderung an, haelt sie `--hold-ms` (Default 1500) und nimmt sie
mit dem Ausgangszustand wieder zurueck.
"
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&argv) {
        eprintln!("shm-spike: {e}");
        std::process::exit(2);
    }
}

fn snapshot(ipc: &Ipc, tag: &str) -> Result<(), String> {
    let line = ipc
        .monitors()?
        .iter()
        .map(|m| {
            format!(
                "{} {},{} t={} s={} disabled={} {}x{}@{:.3}",
                m.name, m.x, m.y, m.transform, m.scale, m.disabled, m.width, m.height, m.refresh_rate
            )
        })
        .collect::<Vec<_>>()
        .join(" | ");
    println!("IPC[{tag}] {line}");
    Ok(())
}

fn run(argv: &[String]) -> Result<(), String> {
    let cmd = argv.first().map(String::as_str).unwrap_or("list");
    if matches!(cmd, "--help" | "-h" | "help") {
        print!("{}", usage());
        return Ok(());
    }

    let mut head: Option<String> = None;
    let mut position: Option<(i32, i32)> = None;
    let mut transform: Option<u32> = None;
    let mut scale: Option<f64> = None;
    let mut disable = false;
    let mut hold_ms = 1500u64;
    let mut bind_version: Option<u32> = None;
    let mut verbose = false;

    let mut it = argv.iter().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} braucht einen Wert"))
        };
        match arg.as_str() {
            "--head" => head = Some(value("--head")?),
            "--pos" => {
                let raw = value("--pos")?;
                let (x, y) = raw
                    .split_once(',')
                    .ok_or_else(|| "--pos erwartet X,Y".to_string())?;
                position = Some((
                    x.parse().map_err(|_| "--pos: X ist keine Zahl".to_string())?,
                    y.parse().map_err(|_| "--pos: Y ist keine Zahl".to_string())?,
                ));
            }
            "--transform" => {
                let raw = value("--transform")?;
                transform = Some(match raw.parse::<u32>() {
                    Ok(degrees) => Transform::Degrees(degrees).to_wlr()?,
                    Err(_) => Transform::Name(raw).to_wlr()?,
                });
            }
            "--scale" => {
                scale = Some(
                    value("--scale")?
                        .parse()
                        .map_err(|_| "--scale ist keine Zahl".to_string())?,
                )
            }
            "--disable" => disable = true,
            "--hold-ms" => {
                hold_ms = value("--hold-ms")?
                    .parse()
                    .map_err(|_| "--hold-ms ist keine Zahl".to_string())?
            }
            "--bind-version" => {
                bind_version = Some(
                    value("--bind-version")?
                        .parse()
                        .map_err(|_| "--bind-version ist keine Zahl".to_string())?,
                )
            }
            "--verbose" => verbose = true,
            other => return Err(format!("unbekanntes Argument {other} — siehe --help")),
        }
    }

    let mut client = Client::connect(verbose, bind_version)?;
    let ipc = Ipc::new()?;
    println!(
        "Protokoll: angeboten={} gebunden={}",
        client.offered_version(),
        client.bound_version()
    );

    if cmd == "list" {
        for head in client.heads() {
            println!(
                "head {}\n  desc={:?} make={:?} model={:?} serial={:?}\n  enabled={} pos={:?} transform={} scale={} vrr={}",
                head.name,
                head.description,
                head.make,
                head.model,
                head.serial,
                head.enabled,
                head.position,
                engine::transform_name(head.transform),
                head.scale,
                head.vrr
            );
            for mode in &head.modes {
                println!(
                    "  mode {}x{}@{:.3}Hz preferred={} current={}",
                    mode.width,
                    mode.height,
                    mode.refresh_mhz as f64 / 1000.0,
                    mode.preferred,
                    mode.current
                );
            }
        }
        return Ok(());
    }
    if cmd != "probe" {
        return Err(format!("unbekannter Befehl {cmd} — siehe --help"));
    }

    let name = head.ok_or("probe braucht --head NAME")?;
    let view = client
        .head(&name)
        .ok_or_else(|| format!("Head {name} nicht gefunden"))?;
    let change = HeadChange {
        enabled: disable.then_some(false),
        position,
        scale,
        transform,
        ..Default::default()
    };
    if change == HeadChange::default() {
        return Err("probe braucht --pos, --transform, --scale oder --disable".to_string());
    }

    snapshot(&ipc, "vorher")?;
    let mut changes = HashMap::new();
    changes.insert(name.clone(), change);
    let outcome = engine::apply_changes(&mut client, &ipc, &changes)?;
    println!("Antwort: {}", outcome.status.as_str());
    snapshot(&ipc, "nach apply")?;

    println!("halte {}ms", hold_ms);
    std::thread::sleep(Duration::from_millis(hold_ms));

    let mut revert = HashMap::new();
    revert.insert(
        name.clone(),
        HeadChange {
            enabled: Some(view.enabled),
            position: Some(view.position),
            scale: Some(view.scale),
            transform: Some(view.transform),
            vrr: Some(view.vrr),
            mode: None,
        },
    );
    println!("Ruecknahme auf den Ausgangszustand");
    let outcome = engine::apply_changes(&mut client, &ipc, &revert)?;
    println!("Antwort (Ruecknahme): {}", outcome.status.as_str());
    snapshot(&ipc, "nach ruecknahme")?;
    println!("--- Protokoll-Ereignisse ---");
    for line in client.log() {
        println!("{line}");
    }
    Ok(())
}
