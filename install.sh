#!/bin/zsh -f
# Install one standalone executable. Never edit .zshrc or the original codex.
emulate -L zsh
set -euo pipefail
umask 077

root=${0:A:h}
bin="$HOME/.local/bin"
lib="$HOME/.local/lib/codex-relay"
action=${1:-install}
link="$bin/codex-relay"
target="$lib/codex-relay"
die() { print -u2 -r -- "$*"; exit 2 }
points_to() { [[ -L "$1" && "$(/usr/bin/readlink "$1")" == "$2" ]] }
legacy_link() {
  local src="$root/bin/$1"
  if [[ "$1" == codex-relay.zsh ]]; then src="$root/shell/$1"; fi
  points_to "$bin/$1" "$src"
}
# Remove only links previously created by Relay. Other files belong to the user.
retire_helpers() {
  local name
  for name in codex-acc-ls codex-nosleep; do
    if points_to "$bin/$name" "$target" || legacy_link "$name"; then
      /bin/rm "$bin/$name"
    fi
  done
  if points_to "$bin/codex-relay.zsh" "$lib/codex-relay.zsh" || legacy_link codex-relay.zsh; then
    /bin/rm "$bin/codex-relay.zsh"
  fi
  if legacy_link codex-tile; then /bin/rm "$bin/codex-tile"; fi
}
fingerprint() {
  (
    cd "$1" || exit 1
    local files=(codex-relay)
    # Version 1.4 and earlier listed both files in the same manifest.
    if [[ -e codex-relay.zsh || -L codex-relay.zsh ]]; then
      [[ -f codex-relay.zsh && ! -L codex-relay.zsh ]] || exit 1
      files+=(codex-relay.zsh)
    fi
    /usr/bin/shasum -a 256 $files
  )
}
verify() {
  local actual
  [[ -f "$lib/.installed" && ! -L "$lib/.installed" && -f "$target" &&
     -x "$target" && ! -L "$target" ]] || return 1
  actual=$(fingerprint "$lib") || return 1
  [[ -n "$actual" && "$actual" == "$(<"$lib/.installed")" ]]
}

[[ -n "$HOME" && "$HOME" == /* && "$HOME" != / ]] || die 'A home directory is required.'
[[ $# -le 1 ]] || die 'Usage: ./install.sh [install | check | uninstall]'
case "$action" in
  install|check|uninstall|--no-build) ;;
  *) die 'Usage: ./install.sh [install | check | uninstall]' ;;
esac
[[ ! -L "$lib" ]] || die "Unexpected link at $lib. No files changed."

if [[ "$action" == uninstall ]]; then
  if points_to "$link" "$target" || legacy_link codex-relay; then /bin/rm "$link"; fi
  retire_helpers
  if verify; then
    if [[ -f "$lib/codex-relay.zsh" ]]; then /bin/rm "$lib/codex-relay.zsh"; fi
    /bin/rm "$target" "$lib/.installed"
    /bin/rmdir "$lib" 2>/dev/null || true
  elif [[ -e "$lib" ]]; then
    print -u2 -r -- "Kept modified files at $lib."
  fi
  print 'Removed Relay links. Profiles, conversations and shell settings are unchanged.'
  exit 0
fi

if ! points_to "$link" "$target"; then
  [[ "$action" != check ]] || die "Incorrect or missing link at $link."
  if [[ -e "$link" || -L "$link" ]]; then
    legacy_link codex-relay || die "Already exists: $link. No files changed."
  fi
fi
if [[ -e "$lib" || "$action" == check ]]; then
  verify || die "Missing or modified files at $lib. No files changed."
fi
if [[ "$action" == check ]]; then
  "$link" --relay-version
  print 'All Relay files and links verified.'
  exit 0
fi

cd "$root"
if [[ "$action" != --no-build ]]; then
  cargo build --release --locked --target-dir "$root/target"
fi
exe="$root/target/release/codex-relay"
[[ -x "$exe" ]] || die 'Missing Relay binary.'
"$exe" --relay-version
/bin/mkdir -p "$bin" "$lib"
stage=$(/usr/bin/mktemp -d "$lib/.install.XXXXXXXX")
trap '/bin/rm -f "$stage/codex-relay" "$stage/.installed" "$stage/link"; /bin/rmdir "$stage" 2>/dev/null || true' EXIT
/usr/bin/install -m 755 "$exe" "$stage/codex-relay"
fingerprint "$stage" > "$stage/.installed"
# Existing processes keep their previous image. Remove the verified old
# shell integration before switching the manifest to the standalone format.
retire_helpers
if [[ -f "$lib/codex-relay.zsh" ]]; then /bin/rm "$lib/codex-relay.zsh"; fi
/bin/mv -f "$stage/codex-relay" "$target"
/bin/mv -f "$stage/.installed" "$lib/.installed"
if legacy_link codex-relay; then
  /bin/ln -s "$target" "$stage/link"
  /bin/mv -fh "$stage/link" "$link"
elif ! points_to "$link" "$target"; then
  /bin/ln -s "$target" "$link"
fi
print 'Installed. Run codex-relay for automatic switching or codex for the original CLI.'
