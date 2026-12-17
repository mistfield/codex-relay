# Optional zsh integration. "command codex" still runs the original CLI directly.
function codex {
  local result=0 label
  {
    "$HOME/.local/bin/codex-relay" -- "$@"
    result=$?
  } always {
    if [[ -t 1 && -t 2 && "$TERM" != dumb ]]; then
      label="${PWD:t}"
      [[ "$PWD" == "$HOME" ]] && label='~'
      label="${label//[^[:print:]]/}"
      if [[ "$TERM_PROGRAM" == Apple_Terminal ]]; then
        printf '\033]1;%s\007\033]2;\007' "$label" >&2
      else
        printf '\033]0;%s\007' "$label" >&2
      fi
    fi
  }
  return $result
}
