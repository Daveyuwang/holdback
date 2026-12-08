#!/bin/sh
# Hook mode, for a session the proxy cannot route (the Claude desktop app): replace private values in what a
# tool returns, put them back into what a tool receives and into the text shown to the user.
# Switched on with HOLDBACK_HOOKS=1 in the settings env. A session routed through the proxy needs none of it.
[ "$HOLDBACK_HOOKS" = 1 ] || exit 0
case "$ANTHROPIC_BASE_URL" in "http://127.0.0.1:${HOLDBACK_PORT:-8787}"/*) exit 0 ;; esac
# Older binaries may allow tools this plugin has no safe PostToolUse answer for.
if [ "$1" = PreToolUse ] && [ "$2" = unsupported ]; then
    printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"holdback has no verified replacement for this tool in hook mode. Use proxy mode to run this tool."}}'
    exit 0
fi
# the install script's folder and cargo's are often missing from the PATH a hook gets
HB=$(command -v holdback) || for d in "$HOME/.local/bin" "${CARGO_HOME:-$HOME/.cargo}/bin"; do [ -x "$d/holdback" ] && HB="$d/holdback" && break; done
out=$([ -x "$HB" ] && "$HB" hook 2>/dev/null) || out=
case "$out" in "{"*) printf '%s\n' "$out"; exit 0 ;; esac
# No answer: holdback is not installed, or is older than this plugin. No tool runs, because its output could
# not be checked.
[ "$1" = PreToolUse ] && printf '{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "holdback hook mode is switched on but the holdback command is missing or out of date, so tool output cannot be checked. Install or update holdback, or switch hook mode off."}}\n'
# Claude Code matched this fixed tool name before starting the hook. A missing binary after PreToolUse must
# still return a schema-valid replacement, including when the user later resumes the session.
if [ "$1" = PostToolUse ]; then
    result=$(awk -F '\t' -v tool="$2" '$1 == tool {print $2; exit}' "${CLAUDE_PLUGIN_ROOT}/hooks/withheld.tsv")
    if [ -n "$result" ]; then
        printf '{"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedToolOutput":%s},"systemMessage":"holdback withheld the tool output because the command did not answer."}\n' "$result"
    fi
fi
exit 0
