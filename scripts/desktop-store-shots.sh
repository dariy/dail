#!/usr/bin/env bash
# The desktop captures behind the store listing's last slide (STORE-18), into <out>/<language>/1.png: the GUI in its dark
# theme over the mail that scripts/android-store-shots.sh shoots on a phone and a tablet, its private message open.
# Usage: scripts/desktop-store-shots.sh <out> <dail>
# Needs Xvfb, xdotool, ffmpeg and jq; store-screenshots.yml runs it. The window is 1280x800 points with two pixels a
# point, the size `cargo xtask store` expects. Its state is set by commands: `dail exec` attaches to the open window. Only
# the account wizard, which a new profile opens and no command closes, takes a key.
set -euo pipefail

out=$1
dail=$2
fixture=$(dirname "$0")/../crates/app-testkit/fixtures/listing.json

run=$(mktemp -d)
pids=()
finish() {
  kill "${pids[@]}" 2> /dev/null || true
  wait
  rm -rf "$run"
}
trap finish EXIT

# Twice as wide as the window, so that the pointer has a place off it and nothing is drawn as hovered.
export DISPLAY=:97
Xvfb "$DISPLAY" -screen 0 5120x1600x24 > "$run/xvfb.log" 2>&1 &
pids+=($!)
until xdotool getdisplaygeometry > /dev/null 2>&1; do sleep 0.2; done

# The window as it is now, as a frame for ffmpeg to write where the arguments say.
grab() {
  ffmpeg -loglevel error -f x11grab -draw_mouse 0 -video_size 2560x1600 -i "$DISPLAY" -frames:v 1 "$@"
}

shoot() {
  local folder=$1 name=$2 email=$3
  local profile=$run/$folder
  app() { "$dail" --backend memory --fixture listing --profile-dir "$profile" "$@"; }
  # The data of a command's receipt.
  ask() { app exec "$@" | jq -c .data; }

  env -u WAYLAND_DISPLAY WINIT_X11_SCALE_FACTOR=2 LIBGL_ALWAYS_SOFTWARE=1 TZ=UTC DAIL_LANG="${folder/-/_}" \
    "$dail" --backend memory --fixture listing --profile-dir "$profile" gui 2> "$run/$folder.log" &
  local gui=$!
  pids+=("$gui")
  # Without the window's socket, `exec` would open a session of its own.
  until [ -S "$profile/dail.sock" ] && xdotool search --onlyvisible --name dail > /dev/null; do
    kill -0 "$gui" 2> /dev/null || { cat "$run/$folder.log" >&2; return 1; }
    sleep 0.2
  done
  # There is no window manager to give it the focus.
  xdotool search --onlyvisible --name dail windowsize --sync 2560 1600 windowfocus --sync mousemove 5119 1599

  ask set_update_policy --args '{"checks":"off"}' > /dev/null
  ask set_theme --args '{"mode":"dark"}' > /dev/null
  ask add_account --args "$(jq -nc --arg email "$email" --arg name "$name" \
    '{preset: "hostinger", email: $email, display_name: $name, password: "demo"}')" > /dev/null
  ask sync_now > /dev/null
  local inbox='' first=''
  until [ -n "$first" ]; do
    sleep 0.2
    inbox=$(ask list_mailboxes | jq -r '.mailboxes[] | select(.role == "inbox") | .id')
    [ -z "$inbox" ] || first=$(ask list_threads --args "{\"mailbox\":\"$inbox\"}" | jq -r '.threads[0].id // empty')
  done
  ask open_mailbox --args "{\"id\":\"$inbox\"}" > /dev/null
  ask open_thread --args "{\"id\":\"$first\"}" > /dev/null
  # The wizard is gone when *Compose*, white in the dark theme, is no longer dimmed.
  local tries=0
  until [ "$(grab -vf crop=1:1:120:172,format=gray -f rawvideo - | od -An -tu1 | tr -d ' ')" = 255 ]; do
    [ $((tries += 1)) -le 20 ] || { echo "$folder: the account wizard stays open" >&2; return 1; }
    xdotool key Escape
    sleep 1
  done
  mkdir -p "$out/$folder"
  grab -y "$out/$folder/1.png"
  kill "$gui"
  wait "$gui" || true
  echo "shot $out/$folder/1.png"
}

while IFS=$'\t' read -r folder name email; do
  shoot "$folder" "$name" "$email" < /dev/null
done < <(jq -r 'to_entries[] | [.key, .value.name, .value.me] | @tsv' "$fixture")
