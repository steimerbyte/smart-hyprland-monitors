# Smart Hyprland Monitors — Plan (2026-12-05)

Ein Ausgangs-Management für Hyprland, das das kann, was GNOME (mutter) und KDE (KWin)
von Haus aus können: Ausgänge automatisch und persistent konfigurieren, per GUI
anordnen, Frameraten/VRR setzen und den Deckel automatisch behandeln — als **ein
Rust-Programm** (Daemon + CLI) mit **einer GUI** daneben. Ersetzt kanshi, wlr-randr,
`lid-display` und die Inhibitor-Unit.

**Namen:** Das Programm heißt **Smart Hyprland Monitors**. Binaries: `shmd` (Daemon),
`shm` (CLI), `shm-gui` (GUI). D-Bus: `org.hyprland.SmartMonitors1`. Konfiguration:
`~/.config/smart-hyprland-monitors/`. Projektordner:
`/home/steimer/workspace/smart-hyprland-monitors` (nach M0 umbenannt).

## 1. Befundlage (am 2026-12-05 an diesem Rechner geprüft)

| Weg | Ergebnis |
|---|---|
| `hyprctl keyword monitor …` | `unknown request` (Hyprland 0.57.2) |
| `hyprctl eval 'hl.monitor({…})'` + `hyprctl reload` | keine Wirkung |
| `wlr-randr` 0.5.0 | Listen geht, **Anwenden wird komplett ignoriert** — auch als vollständige Konfiguration aller vier Heads |
| kanshi 1.9 | funktioniert, aber: Profil matcht nur, wenn es **alle** angeschlossenen Ausgänge nennt (`no profile matched` sonst); kein Zustand pro Ausgang, kein Deckel-Zustand; `kanshictl switch` hält nicht über den nächsten Ausgangswechsel hinaus |
| logind | `HandleLidSwitch=suspend`; `HandleLidSwitchDocked` greift ohne ACPI-Dock-Station nicht → Deckel suspendiert immer, auch mit drei externen Monitoren |
| Ausgangsstatus | `hyprctl monitors` kann einen Modus melden, der real nicht anliegt (DP-5: gemeldet 1920×1080, real 640×480). Wahrheit liefert `wlr-randr --json` |

**Ursache für das Ignorieren fremder Clients (aus M0):** Hyprland 0.57.2 speichert eine
angewandte Konfiguration pro Manager (`COutputManager::m_monitorStates`), und
`getOutputStateFor()` nimmt den **ersten** Manager mit einem Eintrag für den Monitor —
das ist kanshi, weil es sich zuerst gebunden hat. Ein zweiter Client bekommt deshalb
immer `succeeded`, bewegt aber nichts. Daraus folgt die Bedingung für diesen Plan:
**`shmd` muss kanshi ersetzen und der einzige Ausgangs-Client sein.**

## 2. Architektur

```
                 ┌──────────────────────────────┐
  Hyprland  ────►│  shmd (Rust)                 │◄──── logind (D-Bus)
  IPC-Events     │  Policy, Regeln, Persistenz  │      LidClosed, PrepareForSleep,
  wlr-output-mgmt│                              │      Inhibitor, Suspend
                 └───────┬──────────────┬───────┘
                         │ D-Bus        │ Dateien
                 ┌───────▼──────┐  ┌────▼──────────────────────────┐
                 │ shm (CLI)    │  │ ~/.config/smart-hyprland-     │
                 │              │  │ monitors/config.toml, state   │
                 └──────────────┘  └───────────────────────────────┘
                         │ D-Bus
                 ┌───────▼──────────────────┐
                 │ shm-gui (GTK4/adwaita)   │
                 │ + Noctalia-Widget (spät) │
                 └──────────────────────────┘
```

- **Daemon** `shmd`: ein Binary, keine Laufzeitabhängigkeiten. Hört auf
  Hyprland-Events (`monitoradded`, `monitorremoved`, `dpms`, `monitorfocused`) und auf
  logind-D-Bus (`LidClosed`, `PrepareForSleep`), wendet Regeln über
  wlr-output-management an, setzt DPMS über Hyprland-IPC und entscheidet über Suspend.
  Er bindet sich als **erster** Ausgangs-Client, bevor irgendein anderes Werkzeug das
  tut — sonst greift die Erst-Manager-Regel aus §1.
- **CLI** `shm` (gleiches Binary, Unterbefehl): `status`, `apply`, `set`, `lid` —
  ersetzt die wlr-randr-Anwendungsfälle und macht das Ganze skriptbar.
- **GUI** `shm-gui`: Anordnung, Einstellungen pro Ausgang, Deckel-Policy. Spricht nur D-Bus.
- **Noctalia**: Das D-Bus-Interface ist die Integrationsgrenze; ein kleines Widget
  (Status + Aktionen) kommt als eigener Schritt.

## 3. Technik

- Rust, ein Workspace mit drei Targets (`shmd`, `shm`, `shm-gui`).
- Wayland: `wayland-client` + `wayland-protocols-wlr` (wlr-output-management).
- Hyprland-IPC: eigener kleiner Client (Unix-Socket + JSON) oder `hyprland-rs`;
  Events über `.socket2.sock`.
- D-Bus: `zbus` (Session-Bus für das eigene Interface, System-Bus-Zugriff auf logind).
- Config: `serde` + `toml`; Zustand: `serde_json` unter
  `$XDG_STATE_HOME/smart-hyprland-monitors/`.
- Logging: `tracing`; Fehlerbehandlung: `anyhow`/`thiserror`.
- GUI: `gtk4` + `libadwaita` (gtk-rs) — **offene Entscheidung**, siehe §7.

## 4. Funktionsumfang (Ziel: Parität zu GNOME/KDE in den Automatismen)

- Ausgänge über `make`/`model`/`serial` identifizieren, Regeln persistent speichern.
- Setzen: an/aus, Modus (Auflösung + Refreshrate), Position, Skalierung (auch
  fraktional), Transformation, Adaptive Sync (VRR).
- Automatik: Hotplug → Regeln anwenden; unbekannte Ausgänge automatisch anordnen;
  letzte Anordnung je Ausgangsmenge merken; nach Resume neu anwenden.
- Deckel: Policy `ignore` / `suspend` / `lock+suspend`, mit der Bedingung „nur wenn
  keine externen Ausgänge aktiv sind". Der Daemon hält den
  `handle-lid-switch`-Inhibitor selbst — kein logind-Drop-in, kein Root.
- Suspend über logind-D-Bus; Umgang mit fremden Inhibitoren (Block übergehen, wo der
  Nutzer es ausdrücklich will).
- GUI: Drag-&-Drop-Anordnung mit Einrasten, Rotation, Refreshrate, VRR, Skalierung,
  Primärausgang, Live-Vorschau, Regel-Editor pro Ausgangs-ID, Deckel-Policy.
- Nicht Teil des Plans: Nachtlicht/Farbprofile, Workspace-Bindung pro Monitor
  (Hyprland-spezifisch, später optional).

## 5. Schnittstellen

- **Config** `~/.config/smart-hyprland-monitors/config.toml`:
  `[outputs."<make> <model> <serial>"]` mit `enabled`, `mode`, `refresh`, `position`,
  `scale`, `transform`, `vrr`; `[lid]` mit Policy und Bedingung; `[arrange]` für
  Auto-Anordnung.
- **D-Bus** `org.hyprland.SmartMonitors1` (Session-Bus): `ListOutputs`, `GetOutput`,
  `SetOutput`, `Apply`, `SetLidPolicy`, `Reload`; Signale `OutputsChanged`,
  `LidPolicyChanged`, `ConfigChanged`.
- **Zustand**: `$XDG_STATE_HOME/smart-hyprland-monitors/state.json` (letzte bekannte
  Anordnung je Ausgangsmenge, damit ein Wechsel zurück erkannt wird).

## 6. Meilensteine

| # | Inhalt | Ergebnis |
|---|---|---|
| **M0** ✅ | **Machbarkeits-Spike**: minimaler Rust-Client, der Ausgänge listet und über wlr-output-management eine Konfiguration anwendet | Ja/Nein. **Abbruchkriterium:** nimmt Hyprland das Anwenden nicht an, ist dieser Plan in dieser Form tot |
| M1 ✅ | Daemon-Kern: Config-Modell, Ausgangs-Identität, Anwenden bei Hotplug, Persistenz, Logging, Bindung als erster Client | Ausgänge werden beim Anstecken automatisch nach Regeln gesetzt |
| M2 ✅ | Deckel + Suspend: logind-D-Bus, Lid-Policy, Inhibitor, Resume-Reapply | ersetzt `lid-display` und die Inhibitor-Unit |
| M3 ✅ | CLI: `shm status`, `shm apply`, `shm set`, `shm lid` | ersetzt wlr-randr im Alltag |
| M4 ✅ | GUI `shm-gui`: Anordnungs-Canvas, Einstellungen pro Ausgang, Deckel-Policy | kein Editieren von Konfigurationsdateien mehr nötig |
| M5 ✅ | D-Bus `org.hyprland.SmartMonitors1`: ListOutputs/GetOutput/SetOutput/Apply/Reload/SetLidPolicy/GetStatus + zwei Signale. Ein Noctalia-Widget ist **nicht** gebaut | Status und Aktionen für GUI und Shell |
| M6 ✅ | Migration: kanshi, wlr-randr, `lid-display`, Inhibitor-Unit entfernen; User-Unit für `shmd`; Doku | ein Dienst statt fünf Bausteine |

Reihenfolge bewusst so: M0 entscheidet alles Weitere, M4 ist der größte Brocken und
kommt erst, wenn der Kern steht.

## 7. Offene Entscheidungen

1. **GUI-Toolkit**: GTK4/libadwaita (Standard, überall verfügbar, keine Zusatzlaufzeit)
   oder Qt6/QML (näher an Noctalia, als Plugin einbettbar).
2. **IPC**: D-Bus (Desktop-Standard, von GTK, Qt und Noctalia gleichermaßen lesbar)
   oder Unix-Socket mit JSON (schlanker, aber eigene Client-Bibliothek nötig).
3. **Paketierung**: PKGBUILD/AUR oder `cargo install`.
4. **Teststrategie**: Hyprland headless mit virtuellen Ausgängen für Integrationstests,
   sonst nur am echten Dock.

## 8. Risiken

- **M0 kann scheitern** (Erst-Manager-Regel). Deshalb zuerst und mit Abbruchkriterium.
- Hyprland ändert Verhalten zwischen Versionen; 0.57.2 ist die Basis, und dort ist
  `hyprctl keyword` defekt.
- Konflikte mit `monitor=`-Zeilen in der Hyprland-Config: Wenn `shmd` läuft, gehören
  keine Monitor-Regeln mehr in die Hyprland-Config (Doku-Pflicht).
- Der Anordnungs-Canvas in M4 ist der aufwendigste Teil; Umfang klein halten
  (Snap am Raster, keine freie Rotation).
