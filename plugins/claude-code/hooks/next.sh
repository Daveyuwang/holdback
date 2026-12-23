#!/bin/sh
# The line between the holdback workbench and this session: what the user sends there reaches the agent here. It
# works with and without the privacy modes, and does nothing when holdback is missing or older than this plugin.
NEXT="${HOLDBACK_STATE_DIR:-$HOME/.local/state/holdback}/next"
if [ "$1" = step ] || [ "$1" = halted ]; then
    # After every tool call, so nothing is started unless a message waits somewhere.
    for f in "$NEXT"/*/*.stop "$NEXT"/*/halt "$NEXT"/*/*.say; do
        [ -e "$f" ] || continue
        case "$1$f" in halted*.say) ;; *) waits=1 && break ;; esac
    done
    [ "$waits" ] || exit 0
fi
# the install script's folder and cargo's are often missing from the PATH a hook gets
HB=$(command -v holdback) || for d in "$HOME/.local/bin" "${CARGO_HOME:-$HOME/.cargo}/bin"; do [ -x "$d/holdback" ] && HB="$d/holdback" && break; done
[ -x "$HB" ] || exit 0
if [ "$1" = wait ] || [ "$1" = halted ]; then
    # Exit code 7 means that a message came. Code 2 with the message on standard error wakes the agent.
    out=$("$HB" next --wait 2>/dev/null)
    [ $? = 7 ] || exit 0
    printf '%s\n' "$out" >&2
    exit 2
fi
out=$("$HB" next --hook 2>/dev/null)
case "$out" in "{"*) printf '%s\n' "$out" ;; esac
exit 0
