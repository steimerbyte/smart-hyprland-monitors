# Wartung: Vertrag mit Hyprland

Das Projekt ist ein Wayland-Client (`zwlr_output_manager_v1`), ein `hyprctl`-Nutzer und ein
logind-Nutzer. Es gibt **keine** Build-Abhängigkeit zu Hyprland — kaputt geht es nur
dadurch, dass sich das Gegenüber ändert. Genau das prüft der Wartungslauf.

## Laufumgebung

Der Agent läuft **nicht** auf der Workstation: kein Hyprland, kein `hyprctl`, keine Sitzung.
Er arbeitet in einem frischen Klon. Nötig sind `git`, `gh`, Rust (stable) und `curl`; für
die GUI zusätzlich GTK4- und libadwaita-Entwicklungspakete.

## Geprüft wird gegen die Paketversion, nicht gegen „GitHub latest"

Maßgeblich ist, was **pacman ausliefert**. `versions.toml` hält diese Version fest; der
Wartungslauf vergleicht sie und prüft bei Abweichung die drei Kanten an den Quellen des
zugehörigen Upstream-Tags.

```sh
# autoritativ auf einem Arch/CachyOS-System
pacman -Si hyprland noctalia | grep -E "Repository|Version"

# überall sonst (kein pacman nötig)
curl -s https://archlinux.org/packages/extra/x86_64/hyprland/json/ | jq -r '.pkgver + "-" + .pkgrel'
curl -s https://archlinux.org/packages/extra/x86_64/noctalia/json/ | jq -r '.pkgver + "-" + .pkgrel'
```

`pkgver` ist die Upstream-Version (`0.57.2` → Tag `v0.57.2`, `5.6.0` → Tag `v5.6.0`),
`pkgrel` ist der Distributions-Build (`-2.1` bei CachyOS, `-2` bei Arch) und für die
Code-Prüfung irrelevant.

**Nie Mirror-Verzeichnisse scrapen.** Das CachyOS-Verzeichnis enthält Altlasten
(`hyprland-1.5.0-2.1`), während pacman 0.57.2 liefert — solche Karteileichen führen zu
falschen Schlüssen. Gefragt wird die Paketdatenbank (pacman) oder die offizielle JSON-API.

## Die drei Kanten, an denen es bricht

| Kante | Code | Gegenüber | Prüfweg |
|---|---|---|---|
| Lua-Dispatcher | `src/service.rs::panel()` — `hl.dsp.dpms({ monitor = "eDP-1", action = "enable"\|"disable" })` | `src/config/lua/LuaBindings.cpp`, `meta/hl.meta.lua` im Hyprland-Tag | Der Klassiker: `hyprctl dispatch dpms off eDP-1` wird zu `hl.dispatch(dpms off eDP-1)` und ist ein Lua-Syntaxfehler, den Hyprland still verwirft. Nur die Tabellenform wirkt. |
| `hyprctl`-JSON | `src/hypr.rs`, `src/service.rs` — Felder `name`, `width`, `height`, `refreshRate`, `x`, `y`, `transform`, `scale`, `disabled`, `dpmsStatus` | Ausgabe von `hyprctl monitors -j` | Feld umbenannt oder entfernt = Ausgang unsichtbar. |
| Ereignisse | `src/daemon.rs` — `monitoradded`, `monitorremoved`, `focusedmon`, `dpms` | Socket2-Ereignisse von Hyprland | Umbenannt = Daemon reagiert nicht mehr auf Hotplug. |

Die Ereignisnamen stehen in Hyprland unter `src/events/` (`EventManager` / Hook-System) —
nach einem Tag-Wechsel dort gegenlesen, nicht raten.

## Prüfmatrix (jeder Lauf, ohne Sitzung)

```sh
cargo build --release && cargo test && cargo clippy --all-targets -- -D warnings
for d in dbus lid; do (cd $d && cargo build && cargo test && cargo clippy --all-targets -- -D warnings); done
(cd gui && cargo build --release && cargo test)   # nur mit GTK4/libadwaita
```

`cargo test` deckt Engine, Identität, D-Bus und Deckel-Entscheidung ab; es braucht keine
Sitzung. Die GUI-Tests (inkl. `tests/controller.rs` gegen einen Mock auf privatem Bus) laufen
headless, brauchen aber die GTK-Bibliotheken.

## Grenze: was nur die Workstation kann

Diese Punkte sind **nicht** prüfbar ohne echte Sitzung und gehören als offener Punkt in die
Release-Notes, nicht als „getestet" in den Bericht:

- Erst-Manager-Probe (`effect=true`), also ob diese Instanz wirklich der einzige Client ist.
- `hl.dsp.dpms` an einem echten Ausgang, Deckel zu/auf (DPMS + Suspend).
- Hotplug eines echten Ausgangs, `display-mode intern`/`alle`.
- Ein Kabel-/Dock-Wechsel mit realen Monitoren.

## Release

Nur bei vollständig grünem Lauf. SemVer: `0.1.x` = reine Kompatibilitätsanpassung,
`0.2.0` = neues Verhalten, `1.0.0` = Vertrag stabil.

1. Alle vier `Cargo.toml` auf dieselbe Version setzen.
2. `versions.toml`: `hyprland.declared` auf die geprüfte Upstream-Version.
3. Commit `Wartung: Hyprland <alt> -> <neu>` bzw. `Fix: <Kante> für Hyprland <version>`.
4. Tag `v<version>`, Release mit `shm`, `shmd`, `SHA256SUMS`; `shm-gui` nur, wenn es auf
   x86_64-Linux gebaut wurde, und dann mit `ldd --version | head -1` in den Notes.
5. Notes: was sich geändert hat, gegen welche Hyprland-Version geprüft, was **nicht**
   geprüft werden konnte.

Kein Release ohne grünen Lauf. Kein `versions.toml`-Bump ohne grünen Lauf.
