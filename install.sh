#!/bin/zsh -f
# Install one executable and an optional zsh function. Never edit .zshrc or codex.
emulate -L zsh
set -euo pipefail
umask 077

root=${0:A:h}
bin="$HOME/.local/bin"
lib="$HOME/.local/lib/codex-relay"
action=${1:-install}
relay_files=(codex-relay codex-acc-ls codex-nosleep codex-relay.zsh)
die() { print -u2 -r -- "$*"; exit 2 }
target_for() {
  if [[ "$1" == codex-relay.zsh ]]; then print -r -- "$lib/$1"
  else print -r -- "$lib/codex-relay"
  fi
}
points_to() { [[ -L "$1" && "$(/usr/bin/readlink "$1")" == "$2" ]] }
legacy_link() {
  local src="$root/bin/$1"
  if [[ $1 == codex-relay.zsh ]]; then src="$root/shell/$1"; fi
  points_to "$bin/$1" "$src"
}
fingerprint() { (cd "$1" && /usr/bin/shasum -a 256 codex-relay codex-relay.zsh) }
verify() {
  [[ -f "$lib/.installed" && ! -L "$lib/.installed" && -x "$lib/codex-relay" &&
     -f "$lib/codex-relay.zsh" && ! -L "$lib/codex-relay" && ! -L "$lib/codex-relay.zsh" &&
     "$(fingerprint "$lib")" == "$(<"$lib/.installed")" ]]
}

[[ -n "$HOME" && "$HOME" == /* && "$HOME" != / ]] || die 'A home directory is required.'
[[ $# -le 1 ]] || die 'Usage: ./install.sh [install | check | uninstall]'
case "$action" in
  install|check|uninstall|--no-build) ;;
  *) die 'Usage: ./install.sh [install | check | uninstall]' ;;
esac
[[ ! -L "$lib" ]] || die "Unexpected link at $lib. No files changed."

if [[ "$action" == uninstall ]]; then
  for name in $relay_files; do
    if points_to "$bin/$name" "$(target_for "$name")" || legacy_link "$name"; then
      /bin/rm "$bin/$name"
    fi
  done
  if legacy_link codex-tile; then /bin/rm "$bin/codex-tile"; fi
  if verify; then
    /bin/rm "$lib/codex-relay" "$lib/codex-relay.zsh" "$lib/.installed"
    /bin/rmdir "$lib" 2>/dev/null || true
  elif [[ -e "$lib" ]]; then
    print -u2 -r -- "Kept modified files at $lib."
  fi
  print 'Removed Relay links. Profiles, conversations and shell settings are unchanged.'
  exit 0
fi

# Check every destination, including broken links, before the first write.
for name in $relay_files; do
  if points_to "$bin/$name" "$(target_for "$name")"; then continue; fi
  [[ "$action" != check ]] || die "Incorrect or missing link at $bin/$name."
  if [[ -e "$bin/$name" || -L "$bin/$name" ]]; then
    legacy_link "$name" || die "Already exists: $bin/$name. No files changed."
  fi
done
if [[ -e "$lib" || "$action" == check ]]; then
  verify || die "Missing or modified files at $lib. No files changed."
fi
if [[ "$action" == check ]]; then
  "$bin/codex-relay" --relay-version
  print 'All Relay files and links verified.'
  exit 0
fi

cd "$root"
if [[ "$action" != --no-build ]]; then
  cargo build --release --locked --target-dir "$root/target"
fi
exe="$root/target/release/codex-relay"
[[ -x "$exe" && -f "$root/shell/codex-relay.zsh" ]] || die 'Missing binary or zsh integration.'
"$exe" --relay-version
/bin/mkdir -p "$bin" "$lib"
stage=$(/usr/bin/mktemp -d "$lib/.install.XXXXXXXX")
trap '/bin/rm -f "$stage/codex-relay" "$stage/codex-relay.zsh" "$stage/.installed" "$stage/link"; /bin/rmdir "$stage" 2>/dev/null || true' EXIT
/usr/bin/install -m 755 "$exe" "$stage/codex-relay"
/usr/bin/install -m 644 "$root/shell/codex-relay.zsh" "$stage/codex-relay.zsh"
fingerprint "$stage" > "$stage/.installed"
# Rename over the previous executable. Already running clients keep their image.
for name in codex-relay.zsh codex-relay .installed; do
  /bin/mv -f "$stage/$name" "$lib/$name"
done
for name in $relay_files; do
  dest=$(target_for "$name")
  if points_to "$bin/$name" "$dest"; then continue; fi
  if legacy_link "$name"; then
    /bin/ln -s "$dest" "$stage/link"
    /bin/mv -fh "$stage/link" "$bin/$name"
  else
    /bin/ln -s "$dest" "$bin/$name"
  fi
done
if legacy_link codex-tile; then /bin/rm "$bin/codex-tile"; fi
print 'Installed. To enable Relay in zsh, run'
print '  source "$HOME/.local/bin/codex-relay.zsh"'
