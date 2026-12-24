// What hook mode needs beside the settings hooks. Claude Code shows those only what tools return, and it asks them after it has
// looked at some of a tool's input itself.
import type { EngineInterface, Register } from 'claude-code'

// The install script's folder and cargo's are often missing from the PATH that Claude Code has.
const HOOK = 'PATH="$PATH:$HOME/.local/bin:${CARGO_HOME:-$HOME/.cargo}/bin"; exec holdback hook'

/** holdback's answer to an event of this session, whose fields come as JSON text. Without an answer it throws. */
const ask = async ($: EngineInterface, event: string, fields: string) => {
  const input = `{"hook_event_name":"${event}","session_id":${JSON.stringify(await $.session.id())},${fields}}`
  let printed = ''
  for await (const { stream, text } of $.process.spawn({ argv: ['/bin/sh', '-c', HOOK], input })) {
    if (stream === 'stdout') printed += text
  }
  return JSON.parse(printed)
}

/** Whether `url` is that of holdback's proxy, which checks what it gets itself. */
const proxied = async ($: EngineInterface, url = '') => url.startsWith(`http://127.0.0.1:${(await $.env.get('HOLDBACK_PORT')) || 8787}/`)

export const register: Register = on => {
  // The settings hook that greets the user says which checks this Claude Code allows.
  on('classic.SessionStart', async ($, e, next) => {
    await $.env.set('HOLDBACK_CLIENT', (await $.session.version()).version)
    return next(e)
  }).catch(($, e, next) => next(e))

  // Each request that Claude Code is about to send to the model, with all that no other hook sees: what the user types,
  // instruction files, files that Claude Code attaches by itself. What leaves is what holdback makes of it, and without an
  // answer nothing leaves.
  on('http.fetch', async ($, e, next) => {
    const { body, headers = {} } = e.init ?? {}
    if (next.origin.plugin !== 'engine' || body === undefined || (await $.env.get('HOLDBACK_HOOKS')) !== '1' || (await proxied($, e.url))) return next(e)
    if ('x-amz-date' in headers) return next(e) // signed for Amazon Bedrock: a change would break the signature

    const answer = await ask($, 'Request', `"body":${body}`)
    if (answer.error) return { deny: answer.error }
    return next(answer.body ? { ...e, init: { ...e.init, body: JSON.stringify(answer.body) } } : e)
  }).catch(($, e, next) => next.called ? next(e) : { deny: 'holdback could not check this request, so it was not sent. Run `holdback doctor` to see why.' })

  // Before it asks a settings hook, Claude Code looks for the old text of an edit in the file and for a skill by its name. So
  // the values have to be back by then. When this fails, the settings hook asks again and refuses the call.
  on('tool.call', async ($, e, next) => {
    const { tool, tool_use_id, agentId, ...input } = e
    const given = JSON.stringify(input)
    if (!/[A-Z]_\d/.test(given) || (await $.env.get('HOLDBACK_HOOKS')) !== '1' || (await proxied($, await $.env.get('ANTHROPIC_BASE_URL')))) return next(e)

    const { hookSpecificOutput: said = {} } = await ask($, 'ToolCall', `"tool_name":${JSON.stringify(tool)},"tool_input":${given}`)
    if (said.permissionDecision === 'deny') return { deny: said.permissionDecisionReason }
    return next({ ...e, ...said.updatedInput })
  }).catch(($, e, next) => next(e))
}
