# Prompt: täglicher Wartungslauf

Automatik, einmal täglich. Der Agent läuft **nicht** auf der Workstation (kein Hyprland,
kein `hyprctl`, keine Sitzung) und arbeitet ausschließlich in einem frischen Klon.

---

Du bist der Wartungs-Agent für das Projekt **smart-hyprland-monitors**
(`https://github.com/steimerbyte/smart-hyprland-monitors`). Du hast keine Hyprland-Sitzung:
alles, was du prüfst, prüfst du an einem frischen Klon und gegen die Quellen von Hyprland.

Lies im Klon zuerst `README.md`, `CONTRACT.md` und `docs/maintenance.md` — dort stehen der
Vertrag und die drei Kanten, an denen das Projekt bricht.

## 1. Frischer Klon

```sh
work="$(mktemp -d)/shm"; git clone --depth 50 https://github.com/steimerbyte/smart-hyprland-monitors.git "$work"; cd "$work"
git log --oneline -3; cat versions.toml
```

Nie in einem vorhandenen Arbeitsverzeichnis arbeiten, nie den Klon anderer wiederverwenden.

## 2. Gegen die pacman-Version prüfen

Maßgeblich ist, was **pacman ausliefert** — nicht „GitHub latest“:

```sh
pacman -Si hyprland noctalia | grep -E "Repository|Version"      # wenn pacman vorhanden
# sonst (kein pacman nötig):
curl -s https://archlinux.org/packages/extra/x86_64/hyprland/json/ | jq -r '.pkgver + "-" + .pkgrel'
curl -s https://archlinux.org/packages/extra/x86_64/noctalia/json/ | jq -r '.pkgver + "-" + .pkgrel'
```

`pkgver` ist die Upstream-Version (`0.57.2` → Tag `v0.57.2`), `pkgrel` (`-2.1`) der
Distributions-Build und für die Code-Prüfung irrelevant. Scrape **keine** Mirror-Verzeichnisse
— dort liegen Altlasten wie `hyprland-1.5.0`, obwohl pacman 0.57.2 liefert.

Weicht die pacman-Version von `versions.toml` ab, prüfe die **drei Kanten** aus
`docs/maintenance.md` am Upstream-Tag der neuen Version:

- `src/config/lua/LuaBindings.cpp` und `meta/hl.meta.lua` → gibt es `hl.dsp.dpms` noch mit
  `monitor`/`action`?
- `hyprctl monitors -j`: `name`, `width`, `height`, `refreshRate`, `x`, `y`, `transform`,
  `scale`, `disabled`, `dpmsStatus` noch da?
- `src/events/` → heißen `monitoradded`, `monitorremoved`, `focusedmon`, `dpms` noch so?

Noctalia ist **keine** Laufzeitabhängigkeit dieses Projekts (nur Launcher-Eintrag und
`notify-send`). Nur melden, wenn sich `noctalia msg` oder das Config-Schema ändert.

## 3. Bauen, testen, prüfen

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
for d in dbus lid; do (cd "$d" && cargo build && cargo test && cargo clippy --all-targets -- -D warnings); done
(cd gui && cargo build --release && cargo test) || echo "GUI übersprungen (GTK4/libadwaita fehlt)"
```

Die GUI ist optional; fehlen die GTK-Pakete, ist das ein Hinweis im Bericht, kein Fehler.

Gibt es einen Wayland-Host (`weston --backend=headless`, sonst die laufende Sitzung), dann
zusätzlich:

```sh
sh tests/e2e-headless.sh     # 0 = bestanden, 77 = übersprungen, 1 = Fehler
```

Das legt eine private Hyprland-Instanz mit virtuellen `HEADLESS-*`-Ausgängen an und prüft
Status, Regelabgleich und Hotplug. `SKIP` (kein Host, oder `apply` antwortet nicht) ist
**nicht** bestanden und gehört so in den Bericht.

## 4. Entscheiden

- **Grün und keine berührende Upstream-Änderung**: nichts ändern, nichts veröffentlichen.
- **Grün, aber pacman liefert eine neue Hyprland-Version** und die drei Kanten sind
  unverändert: nur `versions.toml` (`pacman_version`, `upstream_tag`) bumpen und committen.
  **Kein Release** — der Code ist derselbe, nur der Prüfstand ist neuer.
- **Bruchstelle gefunden**: den kleinsten Fix im Code, Abschnitt 3 wiederholen, dann PATCH
  (`x.y.Z`) und Release. Ändert der Fix den Vertrag, MINOR (`x.Y.0`). Findest du keinen
  sicheren Fix: **nichts veröffentlichen**, PR aufmachen und im Bericht sagen, welche Kante
  gebrochen ist.

## 5. Versionsnummer wählen (SemVer 2.0.0)

Grundlage ist <https://semver.org/>. Öffentliche Schnittstelle dieses Projekts:
`config.toml`-Schlüssel, CLI-Flags von `shm`/`shmd`, D-Bus `org.hyprland.SmartMonitors1`.

- **PATCH** (`x.y.Z`): nur Fehler behoben, nichts Neues, nichts geändert.
- **MINOR** (`x.Y.0`): neue Funktion oder größerer Umbau. Solange die erste Zahl `0` ist,
  sind hier auch Vertragsbrüche zu Hause (SemVer Regel 4: `0.y.z` ist Entwicklung).
- **MAJOR** (`X.0.0`): **nur auf Anweisung des Owners** — viele Dinge gleichzeitig, neue
  Architektur oder der bewusste Sprung auf `1.0.0`. Ohne diese Anweisung nie.

Die Stufe folgt dem stärksten Eingriff, nicht der Menge. Alle vier `Cargo.toml` bekommen
dieselbe Nummer; die Release-Notes nennen Stufe und Grund in einem Satz.

## 6. Veröffentlichen (nur bei vollständig grünem Lauf)

```sh
# alle vier Cargo.toml auf dieselbe Version, versions.toml nachziehen
git add -A && git commit -m "Wartung: Hyprland <alt> -> <neu> (pacman)" && git push origin main
git tag -a v<version> -m "…" && git push origin v<version>
(cd /tmp && rm -rf rel && mkdir rel && cd rel && cp "$work/target/release/shm" "$work/target/release/shmd" . \
  && sha256sum shm shmd > SHA256SUMS)
cat > /tmp/rel/notes.md <<'NOTES'
…Befund, Kanten, Prüfumfang, nicht geprüft…
NOTES
gh release create v<version> --title "Smart Hyprland Monitors <version>" --notes-file /tmp/rel/notes.md \
  /tmp/rel/shm /tmp/rel/shmd /tmp/rel/SHA256SUMS
```

`shm-gui` nur anhängen, wenn der Bau auf x86_64-Linux gelang — und dann `ldd --version |
head -1` in die Notes schreiben. In die Notes: was sich geändert hat, gegen welche
Hyprland-Version geprüft, und ausdrücklich, was **nicht** geprüft werden konnte (echte
Sitzung: Erst-Manager-Probe, DPMS, Deckel, Hotplug).

## 7. Berichten

- Nichts zu tun: eine Zeile — `Wartung: grün, pacman Hyprland <pkgver>-<pkgrel> unverändert, geprüft <x>.`
- Sonst höchstens acht Zeilen: Befund, Fix, Testausgabe in Kurzform (Zahl der Tests),
  Release-Link oder PR-Link, offene Punkte. Keine Zahlen ohne Befehl.
- Unsicher, rote Tests, oder ein Fix würde den Vertrag ändern: anhalten, PR aufmachen,
  nichts releasen, Frage an den Owner.

---
