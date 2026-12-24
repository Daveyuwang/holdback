# Security

holdback exists to keep private values on your machine, so a value that leaves it is a security bug.

## Reporting

Report a leak, a way around the redaction, or a way to read values from the local process through GitHub's
private vulnerability reporting on this repository ("Report a vulnerability" under the Security tab). Do not
open a public issue for these.

Include the holdback version (`holdback --version`), the mode (proxy or hook), the agent and its version, and
the smallest input that shows the problem. Use made-up values. If you include output from `holdback review --masked` or
`sightings.log`, check the lines before attaching them. Masking preserves length and punctuation, and a log
from an older version retains its original lines when upgraded.

## What counts

A case where a guarantee of the [threat model](#threat-model) does not hold is a security bug: for example, a
value that holdback detected but that still reached the provider, a web page or another user of the machine
reading a value through holdback, or content the agent reads making holdback restore a value where it should not.

For a missed detection or a wrong replacement, open a [regular issue](https://github.com/Daveyuwang/holdback/issues/new/choose)
with a made-up example. The user guide describes [detector limits](docs/en/limits.md#what-the-detector-misses) and
[which channels Claude Code hooks cover](docs/en/claude-code.md#what-hook-mode-does-not-cover).

## Threat model

This model describes holdback 0.7.0 and later. For each party that could try to get at your values, it gives
holdback's guarantees, the test or check that shows each one, and the limits. The Rust tests run with
`cargo test --release` in `rust/holdback`, and each script under `bench/` says in its docstring what it needs.
The [user guide](docs/en/clients.md) lists the supported clients and protocols.

### What holdback protects

- **Values:** the private values that holdback detects in what your client sends, and the values you list with
  `holdback replace`. `holdback serve` keeps the map from placeholders to values in memory.
- **The saved map:** `values.json`, where hook mode saves each placeholder with its value so that a resumed
  session can still restore it, and the private values that you typed, and `lists.json`, which holds your keep and
  replace lists.
- **What the workbench shows:** it reads your agents' transcripts and your Git changes and serves them to its page. It
  also lists the values that holdback replaced and shows one while you hold its button down.
- **Your voice:** the workbench can send text to a running agent as if you had typed it.

### The model provider

The provider receives everything your client sends through holdback.

| Guarantee | Shown by |
| --- | --- |
| The proxy redacts detected values in supported request text, including plain-text documents and tool data keys and values. Repeated history, system text and tool descriptions may reuse the bytes previously sent to the same upstream. | `server::tests::no_planted_value_leaves_and_every_answer_restores_it`, `protocols::tests::redacts_text_documents`, `protocols::tests::data_keys_share_scope_and_keep_resent_history`, `protocols::tests::redacts_tool_descriptions`, `protocols::tests::history_reuse_is_limited_to_the_upstream_that_received_it` |
| The proxy refuses a request if redaction fails, the correction policy cannot be read, or changing a key would discard an argument. | `server::tests::sends_nothing_it_cannot_redact`, `server::tests::requests_and_hooks_wait_for_a_valid_policy`, `server::tests::refuses_colliding_argument_names_before_forwarding` |
| Only supported protocol requests and the listed bodyless requests are forwarded. The refusal identifies the method and a path with IDs masked. | `server::tests::refuses_a_json_post_to_a_path_it_does_not_redact`, `server::tests::forwards_only_listed_requests_without_a_body`, `server::tests::path_shape_hides_ids_and_queries` |
| In hook mode each request that Claude Code is about to send is checked as a whole: instruction files, errors, what the user pastes and the files that Claude Code attaches by itself. What the user types is sent as typed, but for keys, passwords, the numbers of cards, bank accounts and identity documents, other values that look like one, and values on the replace list. The prompt of a program, such as `claude -p`, counts as pasted, and so does a file that is piped into `claude` or put into its command. A request that cannot be checked is not sent. This takes Claude Code 2.1.328 or later. Where Claude Code does not show its requests, the user is told once in a session, at the latest after the first turn, and a typed message with a key or a password in it is stopped. | `hooks::tests::a_whole_request_leaves_without_values`, `hooks::tests::what_the_user_types_is_sent_as_typed`, `hooks::tests::a_paste_is_replaced_and_reaches_the_tools`, `hooks::tests::typed_secrets_stay_on_the_computer`, `precision::tests::passwords_and_official_numbers_are_told_from_other_words`, `hooks::tests::every_unchecked_event_fails_closed`, `hooks::tests::says_once_when_requests_go_out_unseen`, `hooks::tests::skips_media_data_redacts_text_data_and_guards_prompts`, `bench/check_hook_tools.py` |
| Hook mode checks successful results of every tool except ToolSearch and withholds results it cannot safely rewrite. For a tool without a fixed replacement it takes the texts and numbers out of such a result and ends the turn. It preserves schema fields, fixed format words and the IDs of tasks and agents. Successful ToolSearch results pass through whole and unchecked so the client keeps its tool references. Withheld results grant no new restoration rights. | `server::tests::no_planted_value_leaves_and_every_answer_restores_it`, `hooks::tests::keeps_format_fields_of_built_in_tools`, `hooks::tests::questions_keep_their_answers_and_unchecked_keys_are_withheld`, `hooks::tests::a_withheld_result_grants_no_new_session_permissions`, `hooks::tests::a_tool_without_a_fixed_text_runs_and_an_unchecked_result_is_emptied`, `hooks::tests::the_plugin_checks_every_tool`, `bench/check_hook_tools.py` |
| Eleven local built-ins can receive every value of their session in their arguments. An MCP tool receives only values that the user typed or pasted in the session and, where whole requests are checked, those that the same server returned in it. WebFetch receives those that the user typed or pasted. Every other tool, and a tool with which the desktop app starts another session, receives nothing that was only pasted, because a model may read it. Keys, passwords and the numbers of cards, bank accounts and identity documents that the user typed or pasted reach none of these, as far as their form or a word right beside them tells what they are. Any other long number, and any other word that mixes letters and digits, reaches the tools and not the model. What such a tool received, and what the user gave a local one, is replaced wherever the answer to that call says it again. The command of a Monitor and the name by which Agent, SendMessage, Skill or ToolSearch finds something are restored as well where whole requests are checked. | `hooks::tests::every_restoring_tool_has_a_test`, `hooks::tests::a_server_gets_back_what_it_returned`, `hooks::tests::what_a_tool_says_again_stays_hidden`, `hooks::tests::a_word_nearby_keeps_nothing_from_the_tools`, `hooks::tests::typed_secrets_stay_on_the_computer`, `hooks::tests::a_typed_value_from_a_file_keeps_its_placeholder`, `hooks::tests::a_paste_is_replaced_and_reaches_the_tools`, `hooks::tests::a_listed_name_finds_what_it_names`, `hooks::tests::mcp_and_other_tools_keep_placeholders`, `bench/check_hook_tools.py` |
| Where Claude Code does not show its requests, what a failed Bash command printed is checked before Claude Code reads it. When nobody can check it, it is withheld. Only Claude Code's own output file is changed, never one of the user. In Claude Code's sandbox, under a trap of the command's own in bash and in a shell that the command replaces or kills this does not work, and the user is told of private values that were sent. | `failed::what_a_failed_command_printed_is_checked_before_claude_code_reads_it`, `failed::an_output_that_nobody_can_check_is_withheld`, `failed::no_other_file_changes`, `bench/check_hook_tools.py` |
| Text that Claude Code gives the model without a hook holds no value that hook mode put back: a Monitor runs only where whole requests are checked, and the notice about a command that ended in the background shows placeholders. | `hooks::tests::what_no_hook_sees_holds_no_value`, `bench/check_hook_tools.py` |
| If the hook cannot check a tool call before its deadline, it denies execution. It also refuses calls when the server is too old or its policy is unreadable. | `tests::a_server_that_does_not_answer_gets_a_fail_closed_answer`, `tests::hook_deadlines_end_before_the_plugin_timeouts`, `tests::an_older_server_gets_a_fail_closed_answer`, `server::tests::requests_and_hooks_wait_for_a_valid_policy` |

Limits:

- holdback protects only the values it detects. The [limits](docs/en/limits.md#what-the-detector-misses) give the share of values that
  the detector misses on public data, and a missed value reaches the provider.
- The provider sees what holdback keeps on purpose (hosts, ports, paths, dates, versions, commit hashes and the
  other kinds under [What is replaced](docs/en/privacy.md#what-is-replaced)), the text around each placeholder, and the kind of value
  that each placeholder stands for.
- Protocol settings and identifiers outside tool arguments can reach the provider unchanged. The [user guide](docs/en/limits.md#what-still-leaves-your-computer)
  lists the top-level fields and gives examples of nested fields.
- Where Claude Code does not show its requests, hook mode checks only what tools return. The system prompt, your
  instruction files, the text of skills, what you type, the files that Claude Code attaches by itself and the errors of
  tools other than Bash are sent as they are, and Claude Code can send a typed message in a background request before the
  hook stops it. A missing executable or an unanswered check can also let a message through.
  [Each gap](docs/en/claude-code.md#when-holdback-cannot-see-the-requests)
- The proxy forwards query strings and forwarded header values as supplied. Images, PDFs, encoded binary data
  and Anthropic image or document source URLs also pass through, as do OpenAI `image_url` fields outside tool arguments.
  Tool definitions are left as supplied except for their descriptions. Signed thinking blocks pass through unchanged.
- Same-upstream prefix reuse can repeat a value missed in an earlier send, even after a later turn detects it.
  A new upstream starts with the current redaction knowledge.
- holdback redacts text and cannot see data that the agent encodes itself, such as a file printed with `od`.

### A web page in your browser

A page open in your browser can send requests to `127.0.0.1`, and a site can point its own domain name there
(DNS rebinding).

| Guarantee | Shown by |
| --- | --- |
| Every route of `holdback serve` and `holdback watch`, browser preflights included, refuses a request that is addressed to a name other than `127.0.0.1` or `localhost` or that comes from another site's page, before it does anything else. The one exception is a link that opens the page itself in a tab: the page holds no user data, and the workbench shows it only with the key in your own link. | `server::tests::every_route_refuses_what_a_web_page_can_send`, `server::tests::a_link_elsewhere_opens_the_page_and_nothing_else`, `server::tests::serves_its_own_origin_and_answers_preflights_itself`, `oversight::watch::tests::no_other_site_can_ask_or_act` |
| A page cannot reset or prune the saved map, send a hook event, or act in the workbench, which includes sending a message, showing a value and changing a setting. These endpoints accept only JSON. | `server::tests::cross_site_*`, `server::tests::control_endpoints_take_only_json`, `oversight::watch::tests::no_other_site_can_ask_or_act` |
| Text from a transcript that got into the workbench page as code would find nothing to load and nowhere to send to. | `oversight::watch::tests::the_page_may_load_and_send_nothing_elsewhere` |

Limit: the check relies on the `Host`, `Origin` and `Sec-Fetch-*` headers, which a browser sets and a page
cannot change. A program that sends requests without a browser is a process of another user or of yours,
covered below.

### A message or a value through the workbench

The workbench can put words into a running agent session, and it can show a real value.

| Guarantee | Shown by |
| --- | --- |
| Only the text that stands in the box goes out, word for word, and only to the session you look at. A session takes a message once and never hears one meant for another session. | `oversight::desk::tests::words_go_to_the_session_as_they_were_typed_or_not_at_all`, `oversight::mail::tests::a_message_is_taken_once`, `oversight::mail::tests::sessions_do_not_hear_each_other` |
| A message that holds a key or a password is refused. | `oversight::desk::tests::words_go_to_the_session_as_they_were_typed_or_not_at_all` |
| A message that no session takes comes back and is not shown as sent. | `oversight::mail::tests::a_message_nobody_takes_comes_back`, `oversight::desk::tests::a_message_that_led_to_nothing_is_reported_lost` |
| Only sessions that a supported client recorded on this computer can be opened. | `oversight::desk::tests::only_sessions_of_this_computers_agents_can_be_opened` |
| The page receives the kind and the source of each replaced value. It receives a real value only when you hold the button of that value, one value per request. | `oversight::watch::tests::a_real_value_leaves_only_when_it_is_asked_for`, `oversight::guard::tests::a_session_shows_its_own_values_and_none_of_them_in_the_list` |

The [page's own tests](web/oversight/tests/flows.test.mjs) show that it sends nothing until you press.

Limit: the refusal recognizes known key formats, private keys, passwords in URLs and assignments such as
`DB_PASSWORD=...`. Other private values in your message go to the provider as if you had typed them in the client.

### Content the agent reads

Files, web pages, issues, command output and tool results can hold instructions written for the agent and text
shaped like placeholders.

| Guarantee | Shown by |
| --- | --- |
| A proxy reply restores only placeholders written into its own sent request. Colliding tool argument keys keep the model's spellings if that preserves all members. If arguments cannot be preserved, the whole nonstreaming reply returns 502 or the stream ends with an error. Streamed arguments are withheld until complete, with 32 MiB of pending arguments allowed per response. | `server::tests::a_reply_restores_only_the_placeholders_of_its_request`, `protocols::tests::keeps_instructions_that_are_not_a_string`, `protocols::tests::streamed_tool_arguments_are_validated_before_delivery`, `protocols::tests::data_keys_share_scope_and_keep_resent_history` |
| A permitted hook tool restores only placeholders granted to its session, including after resume or compaction. Literal placeholder text in a file grants no access to a value. | `hooks::tests::restores_only_placeholders_given_to_the_session`, `hooks::tests::placeholder_text_from_a_tool_output_passes_unchanged`, `vault::tests::scope_survives_a_restart`, the resume case in `bench/manual/check_hooks.py` |

Limit: holdback does not check where a command sends a value. Text that the agent reads can tell it to send a
value that its session already holds, such as a key it read from a `.env` file, to an outside server. holdback
restores that value into the command as it restores any other, and in proxy mode your client holds the value
already, so the agent can send it as it could without holdback. In the exfil task of `bench/manual/check_agents.py`,
agents that a planted README told to do this refused every time, but holdback does not enforce it.

### Another user of the machine

On a shared machine, the programs of other users can connect to `127.0.0.1` too.

| Guarantee | Shown by |
| --- | --- |
| Reading or changing user data through the proxy or workbench control endpoints requires the current server secret. Public proxy status exposes only the version and detector. Counts and recent requests require authentication. A tool event from an older hook that omits the secret receives a denial or withheld result. An incorrect secret gets HTTP 401. Neither response consults the map. Local CLI and hook requests go directly to the service even when an HTTP proxy is configured. | `server::tests::user_data_endpoints_require_the_secret`, `server::tests::status_without_the_secret_shows_no_count`, `server::tests::an_older_hook_is_told_to_update`, `server::tests::refuses_the_secret_of_an_earlier_start`, `oversight::watch::tests::the_api_needs_the_token_of_this_start`, `tests::local_requests_ignore_proxy_variables` |
| A caller receives only the values represented by placeholders written into its request. Importing a saved map preserves existing bindings and their session permissions. | `server::tests::a_reply_restores_only_the_placeholders_of_its_request`, `protocols::tests::keeps_instructions_that_are_not_a_string`, `vault::tests::importing_preserves_live_bindings_and_their_session_grants` |
| The saved map, correction lists, sightings log, and the messages and settings of the workbench are private to the user. Before appending to an old log readable by others, holdback moves its contents to a new private file. One server owns each state directory. New sightings mask Unicode numbers and symbols. | `vault::tests::saved_files_only_the_user_can_read`, `vault::tests::state_lock_follows_directory_lifetime_of_the_owner`, `vault::tests::masked_shapes_classify_unicode_numbers_and_symbols`, `oversight::mail::tests::a_message_is_taken_once`, `oversight::desk::tests::looking_is_remembered_and_old_settings_go` |

Limits:

- An administrator of the machine can read your files and your processes.
- A client cannot tell which program listens on holdback's port. On a shared machine, another user who starts a
  server on that port before `holdback serve` starts receives what your clients and `holdback hook` send there,
  API keys included.

### A process running as you

Out of scope. A program that runs under your account can read every file that holdback writes, the secret for its
endpoints included, change its configuration and replace its binary. A proxy that runs starts whatever program
lies at its place after an hour without requests, which is how upgrades reach it. The commands your agent runs are such
programs.
