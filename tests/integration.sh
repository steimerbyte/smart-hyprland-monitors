#!/bin/sh
# Integrationstest gegen einen virtuellen Ausgang (Hyprland 0.57.2, kanshi aktiv).
#
# Die vier echten Ausgaenge (eDP-1, HDMI-A-1, DP-5, DP-6) werden nur gelesen und am Ende
# mit dem Vorher-Zustand verglichen. Virtuelle Ausgaenge und der Test-Daemon werden in
# jedem Fall abgebaut (trap).
#
# Aufruf:  sh tests/integration.sh            (aus dem Projektordner)
#          BIN=/pfad/zu/target/debug sh tests/integration.sh
set -u

PROJ="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${BIN:-$PROJ/target/debug}"
TMP="$(mktemp -d)"
DAEMON_PID=""
VIRT=""

cleanup() {
    [ -n "$DAEMON_PID" ] && kill "$DAEMON_PID" 2>/dev/null
    for n in $(hyprctl monitors -j 2>/dev/null | jq -r '.[].name' | grep '^HEADLESS'); do
        hyprctl output remove "$n" >/dev/null 2>&1
    done
    rm -rf "$TMP"
}
trap cleanup EXIT INT TERM

fail() {
    echo "FAIL: $*"
    exit 1
}
ok() {
    echo "OK: $*"
}

real_randr() {
    wlr-randr --json |
        jq -c '[.[] | select(.name | test("^(eDP-1|HDMI-A-1|DP-5|DP-6)$"))
               | {name, pos: [.position.x, .position.y], transform, scale, enabled}]
               | sort_by(.name)'
}

real_hyprctl() {
    hyprctl monitors -j |
        jq -c '[.[] | select(.name | test("^(eDP-1|HDMI-A-1|DP-5|DP-6)$"))
               | {name, x, y, transform, scale, disabled, w: .width, h: .height, hz: .refreshRate}]
               | sort_by(.name)'
}

virt_state() {
    wlr-randr --json | jq -c --arg n "$VIRT" \
        '.[] | select(.name == $n) | {pos: [.position.x, .position.y], transform, scale, enabled}'
}

echo "=== Vorher: die vier echten Ausgaenge ==="
BEFORE_RANDR="$(real_randr)"
BEFORE_HYPR="$(real_hyprctl)"
echo "wlr-randr: $BEFORE_RANDR"
echo "hyprctl:   $BEFORE_HYPR"
[ -n "$BEFORE_RANDR" ] || fail "wlr-randr liefert keine Ausgaenge"
kanshi_active="$(systemctl --user is-active kanshi)"
[ "$kanshi_active" = "active" ] || fail "kanshi ist nicht aktiv ($kanshi_active)"

echo
echo "=== T1: Regel auf virtuellem Ausgang anwenden, pruefen, zuruecknehmen ==="
hyprctl output create headless >/dev/null 2>&1 || fail "hyprctl output create fehlgeschlagen"
sleep 1
VIRT="$(hyprctl monitors -j | jq -r '.[].name' | grep '^HEADLESS' | head -1)"
[ -n "$VIRT" ] || fail "kein virtueller Ausgang gefunden"
echo "virtueller Ausgang: $VIRT"
ORIG="$(virt_state)"
echo "Ausgangszustand: $ORIG"
ORIG_POS="$(echo "$ORIG" | jq -r '.pos | "\(.[0]),\(.[1])"')"
ORIG_SCALE="$(echo "$ORIG" | jq -r '.scale')"
ORIG_TRANSFORM="$(echo "$ORIG" | jq -r '.transform')"

cat >"$TMP/rule.toml" <<EOF
[[output]]
name = "$VIRT"
position = [100, 200]
scale = 1
EOF

"$BIN/shm" apply --config "$TMP/rule.toml" --state "$TMP/state.json" >"$TMP/t1.log" 2>&1
T1_APPLY=$?
echo "shm apply exit=$T1_APPLY"
cat "$TMP/t1.log"
[ "$T1_APPLY" -eq 0 ] || fail "T1: shm apply exit $T1_APPLY"

APPLIED="$(virt_state)"
echo "nach apply: $APPLIED"
echo "$APPLIED" | jq -e '.pos == [100, 200] and .scale == 1' >/dev/null ||
    fail "T1: Aenderung nicht in wlr-randr sichtbar ($APPLIED)"
ok "T1a: Regel angewendet, wlr-randr zeigt position=100,200 scale=1"

jq -e --arg n "$VIRT" '.outputs[] | select(.name == $n) | .position == [100, 200] and .scale == 1' \
    "$TMP/state.json" >/dev/null || {
    cat "$TMP/state.json"
    fail "T1: Zustandsdatei enthaelt den angewandten Zustand nicht"
}
ok "T1b: Zustandsdatei enthaelt den angewandten Zustand"

"$BIN/shm" set "$VIRT" "position=$ORIG_POS" "scale=$ORIG_SCALE" "transform=$ORIG_TRANSFORM" \
    >"$TMP/t1c.log" 2>&1
T1_SET=$?
echo "shm set exit=$T1_SET"
cat "$TMP/t1c.log"
[ "$T1_SET" -eq 0 ] || fail "T1: shm set exit $T1_SET"
BACK="$(virt_state)"
echo "nach ruecknahme: $BACK"
[ "$BACK" = "$ORIG" ] || fail "T1: virtueller Ausgang nicht im Ausgangszustand ($BACK vs $ORIG)"
ok "T1c: zurueckgenommen, virtueller Ausgang wie vorher"

echo
echo "=== T2: bereits gebundener Manager wird erkannt und gemeldet ==="
cat >"$TMP/daemon.toml" <<EOF
[[output]]
name = "$VIRT"
position = [300, 400]
EOF
"$BIN/shmd" --config "$TMP/daemon.toml" --state "$TMP/daemon-state.json" --no-selfcheck \
    >"$TMP/daemon.log" 2>&1 &
DAEMON_PID=$!
sleep 2
if ! kill -0 "$DAEMON_PID" 2>/dev/null; then
    cat "$TMP/daemon.log"
    fail "T2: Test-Daemon laeuft nicht"
fi
DAEMON_STATE="$(virt_state)"
echo "Daemon-Zustand: $DAEMON_STATE"
echo "$DAEMON_STATE" | jq -e '.pos == [300, 400]' >/dev/null ||
    fail "T2: Daemon hat seine Regel nicht angewendet ($DAEMON_STATE)"

cat >"$TMP/second.toml" <<EOF
[[output]]
name = "$VIRT"
position = [700, 800]
EOF
"$BIN/shm" apply --config "$TMP/second.toml" --state "$TMP/second-state.json" \
    >"$TMP/t2.log" 2>&1
T2_APPLY=$?
echo "zweiter Client: shm apply exit=$T2_APPLY"
cat "$TMP/t2.log"
[ "$T2_APPLY" -eq 1 ] || fail "T2: erwartet exit 1 (nicht angekommen), war $T2_APPLY"
grep -q "anderer wlr-output-management-Client" "$TMP/t2.log" ||
    fail "T2: keine Warnung im Log des zweiten Clients"
grep -q "Erst-Manager-Pruefung" "$TMP/t2.log" ||
    fail "T2: keine Erst-Manager-Pruefung im Log"
SECOND_STATE="$(virt_state)"
echo "nach zweitem Client: $SECOND_STATE"
echo "$SECOND_STATE" | jq -e '.pos == [300, 400]' >/dev/null ||
    fail "T2: zweiter Client hat trotzdem etwas bewegt ($SECOND_STATE)"
ok "T2: gebundener Manager erkannt, gemeldet, Aenderung des zweiten Clients kam nicht an"

kill "$DAEMON_PID" 2>/dev/null
DAEMON_PID=""

echo
echo "=== Aufraeumen vor T5: alle virtuellen Ausgaenge weg ==="
remove_all_virtual() {
    for n in $(hyprctl monitors -j | jq -r '.[].name' | grep '^HEADLESS'); do
        hyprctl output remove "$n" >/dev/null 2>&1
    done
    sleep 1
}
remove_all_virtual
VIRT=""
LEFT="$(hyprctl monitors -j | jq -r '.[].name' | grep '^HEADLESS' || true)"
[ -z "$LEFT" ] || fail "virtuelle Ausgaenge liessen sich nicht entfernen: $LEFT"
ok "Zwischenstand: keine virtuellen Ausgaenge"

echo
echo "=== T5: Daemon reagiert auf Hotplug (monitoradded) ==="
# Virtuelle Ausgaenge haben leere make/model/serial; `model = ""` trifft genau sie.
cat >"$TMP/event.toml" <<'EOF'
[[output]]
model = ""
position = [100, 200]
EOF
"$BIN/shmd" --config "$TMP/event.toml" --state "$TMP/event-state.json" --no-selfcheck \
    >"$TMP/event.log" 2>&1 &
DAEMON_PID=$!
sleep 2
kill -0 "$DAEMON_PID" 2>/dev/null || {
    cat "$TMP/event.log"
    fail "T5: Daemon laeuft nicht"
}
echo "Daemon laeuft, noch kein virtueller Ausgang"
hyprctl output create headless >/dev/null 2>&1 || fail "T5: output create fehlgeschlagen"
sleep 2
VIRT="$(hyprctl monitors -j | jq -r '.[].name' | grep '^HEADLESS' | head -1)"
[ -n "$VIRT" ] || fail "T5: kein virtueller Ausgang gefunden"
EVENT_STATE="$(virt_state)"
echo "nach monitoradded: $EVENT_STATE"
echo "$EVENT_STATE" | jq -e '.pos == [100, 200]' >/dev/null || {
    cat "$TMP/event.log"
    fail "T5: Daemon hat auf monitoradded nicht angewendet ($EVENT_STATE)"
}
grep -q "monitoradded" "$TMP/event.log" || {
    cat "$TMP/event.log"
    fail "T5: kein monitoradded im Daemon-Log"
}
ok "T5: Daemon hat auf monitoradded die Regel angewendet"
kill "$DAEMON_PID" 2>/dev/null
DAEMON_PID=""
remove_all_virtual
VIRT=""

echo
echo "=== Aufraeumen und Vergleich ==="
if [ -n "$VIRT" ]; then
    hyprctl output remove "$VIRT" >/dev/null 2>&1 || fail "hyprctl output remove fehlgeschlagen"
    VIRT=""
fi
sleep 2
AFTER_RANDR="$(real_randr)"
AFTER_HYPR="$(real_hyprctl)"
echo "wlr-randr nachher: $AFTER_RANDR"
echo "hyprctl nachher:   $AFTER_HYPR"
[ "$BEFORE_RANDR" = "$AFTER_RANDR" ] ||
    fail "die vier echten Ausgaenge haben sich geaendert (wlr-randr): $BEFORE_RANDR -> $AFTER_RANDR"
[ "$BEFORE_HYPR" = "$AFTER_HYPR" ] ||
    fail "die vier echten Ausgaenge haben sich geaendert (hyprctl): $BEFORE_HYPR -> $AFTER_HYPR"
ok "T3: die vier echten Ausgaenge sind unveraendert"

LEFT="$(hyprctl monitors -j | jq -r '.[].name' | grep '^HEADLESS' || true)"
[ -z "$LEFT" ] || fail "virtuelle Ausgaenge uebrig: $LEFT"
ok "T3b: keine virtuellen Ausgaenge uebrig"

kanshi_active="$(systemctl --user is-active kanshi)"
kanshi_profile="$(kanshictl status 2>/dev/null | sed -n 's/^Current profile: //p')"
[ "$kanshi_active" = "active" ] || fail "kanshi ist nicht mehr aktiv ($kanshi_active)"
[ "$kanshi_profile" = "docked" ] || fail "kanshi-Profil ist nicht docked ($kanshi_profile)"
ok "T4: kanshi aktiv, Profil docked"

echo
echo "ALLE INTEGRATIONSTESTS OK"
echo "Exit-Codes: T1 apply=$T1_APPLY set=$T1_SET, T2 apply=$T2_APPLY (erwartet 1)"
exit 0
