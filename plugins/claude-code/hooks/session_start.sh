#!/bin/sh
# Start the privacy proxy if Claude Code is routed through it, and warn when it is not.
PORT="${HOLDBACK_PORT:-8787}"
BASE="http://127.0.0.1:$PORT"
# the log of a proxy that this script starts, in the state folder that holdback uses, which only the user can read
LOG="${HOLDBACK_STATE_DIR:-$HOME/.local/state/holdback}/holdback.log"
say() { printf '{"systemMessage": "%s"}\n' "$1"; exit 0; }
# the install script's folder and cargo's are often missing from the PATH a hook gets
HB=$(command -v holdback) || for d in "$HOME/.local/bin" "${CARGO_HOME:-$HOME/.cargo}/bin"; do [ -x "$d/holdback" ] && HB="$d/holdback" && break; done

case "$ANTHROPIC_BASE_URL" in
  "$BASE"/*) ;;
  *) if [ "$HOLDBACK_HOOKS" = 1 ]; then  # hook mode: `holdback hook` starts the local process and answers
       # No hook can change what a failed command printed. Claude Code runs this line in the shell of each Bash command,
       # before the command, and it has the output checked at the end. An older holdback, which cannot, gets no line.
       if [ -n "$CLAUDE_ENV_FILE" ] && [ -x "$HB" ] && ! grep -qs __holdback_end "$CLAUDE_ENV_FILE" && "$HB" hook failed </dev/null >/dev/null 2>&1; then
         cat >>"$CLAUDE_ENV_FILE" <<EOF
__holdback_end() { local s=\$?; [ \$s = 0 ] || "$HB" hook failed </dev/null 2>/dev/null; return \$s; }; if [ -n "\$ZSH_VERSION" ]; then zshexit_functions+=(__holdback_end); else trap __holdback_end EXIT; fi
EOF
       fi
       out=$([ -x "$HB" ] && "$HB" hook 2>/dev/null)
       case "$out" in "{"*) printf '%s\n' "$out"; exit 0 ;; esac
       say "holdback: hook mode is switched on but the holdback command is missing or out of date, so tool calls will be denied. See the holdback README to install it"
     fi
     [ "$CLAUDE_CODE_ENTRYPOINT" = claude-desktop ] && say "holdback: off. The Claude desktop app sets its own API address and ignores ANTHROPIC_BASE_URL from settings, so this session sends private values as is. Set HOLDBACK_HOOKS to 1 in settings.json env for hook mode, or run holdback run claude in a terminal."
     say "holdback: Claude Code is NOT routed through the privacy proxy, so private values are sent as is. Set ANTHROPIC_BASE_URL to $BASE/anthropic in settings.json env." ;;
esac

status() { curl --noproxy '*' -fsS "$BASE/_holdback/status" 2>/dev/null; }
if runs=$(status); then
  # since 1.1.9 a proxy lets a newer program take over by itself
  runs=$(printf '%s' "$runs" | sed -n 's/.*"version":"\([^"]*\)".*/\1/p')
  has=$([ -x "$HB" ] && "$HB" --version 2>/dev/null | cut -d' ' -f2)
  old=
  case "$runs" in "$has") ;; 0.* | 1.0.* | 1.1.[0-8]) [ -n "$has" ] && old=" The proxy still runs holdback $runs: \`holdback doctor\` says how to restart it." ;; esac
  say "holdback: on. Private values stay on this machine.$old Status: $BASE/_holdback"
fi
[ -x "$HB" ] || say "holdback: the proxy is not running and the holdback command is not installed, so Claude Code cannot reach the model. See the holdback README to install it"

# The server that acquires the state folder opens its private log.
nohup "$HB" serve --port "$PORT" --startup-log </dev/null >/dev/null 2>&1 &
i=0
while [ $i -lt 110 ]; do
  status >/dev/null && say "holdback: started. Private values stay on this machine. Status: $BASE/_holdback"
  sleep 1; i=$((i + 1))
done
say "holdback: the proxy did not start within 110 s; see $LOG"
