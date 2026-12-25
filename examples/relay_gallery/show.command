#!/bin/zsh
# Launch only the offline studies. All Ghostty options are per process.
set -eu
cd -- "${0:A:h}/../.."
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
bin="$PWD/target/release/examples/relay_gallery"
cargo build --locked --release --target-dir target --example relay_gallery

read -r w h <<< "$(/usr/bin/osascript -l JavaScript -e '
    ObjC.import("AppKit")
    const s = $.NSScreen.screens.objectAtIndex(0).visibleFrame.size
    Math.floor(s.width) + " " + Math.floor(s.height)
')"

# One centered stage. The measured 11 pt cells are 6.5 × 14.5 macOS points.
cols=$(( (w * 82 / 100 - 46) * 2 / 13 ))
rows=$(( (h * 90 / 100 - 80) * 2 / 29 ))
x=$(( (w - cols * 13 / 2 - 46) / 2 ))
y=$(( (h - rows * 29 / 2 - 80) / 2 ))
/usr/bin/open -na Ghostty --args \
    --font-size=11 --window-width="$cols" --window-height="$rows" \
    --window-padding-x=10 --window-padding-y=6 \
    --window-position-x="$x" --window-position-y="$y" \
    --keybind=f=toggle_fullscreen \
    --macos-titlebar-proxy-icon=hidden --window-save-state=never \
    --shell-integration=none --abnormal-command-exit-runtime=0 \
    --wait-after-command=false -e "$bin" --cinder
