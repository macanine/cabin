# ACP provider parity with Orca

Reference: [stablyai/orca@aa7691f](https://github.com/stablyai/orca/tree/aa7691f73aa8a758b11a862f4bfc41e8213ff783)
(MIT, © 2026 Lovecast Inc.). Paths below are relative to `src/main/` in that revision.
Ported code keeps the notice in
[provider_rules.rs](../core/src/agent_runtime/acp/provider_rules.rs).

Orca drives Claude Code (`claude/structured/`, stream-json through the Agent SDK), Codex
(`codex/app-server/`) and Pi (`pi/rpc/`) through native protocols, and OpenCode and
Antigravity through ACP (`acp/acp-dialects/`). Cabin uses ACP for all five
(`@agentclientprotocol/claude-agent-acp`, `codex-acp`, `pi-acp`, `opencode2 acp`, `agy acp`).
For the three native integrations, only observable behavior the ACP adapter exposes can be
mapped; the gaps below name the adapter limit.

Status: **ported** (implemented here, with tests), **parity** (Cabin already behaved this
way; evidence cited), **open** (difference kept, with the reason).

## Antigravity (`agy acp`)

| Behavior | Orca source and test | Cabin before | Outcome and verification |
|---|---|---|---|
| Reply-text failure notices end the turn as failed (401, executor error, bad key, Gemini client, rebuild failure) | `acp-dialects/antigravity-dialect.ts` (`TURN_FAILURE_NOTICE`), `acp-reply-notice-failure.ts` | Shown as assistant text; turn succeeded | **Ported**: `AntigravityDialect::rewrite_update` turns the chunk into an error notice and `run_turn` finishes the turn as failed. `provider_rules_tests::turn_failure_notices_and_retries_are_recognized`, `view::tests::an_antigravity_quota_notice_fails_the_turn_instead_of_becoming_a_reply` |
| Executor-error lines lead with Google's sentence; raw line kept under details | `antigravity-executor-error.ts` + `.test.ts` | Raw line | **Ported** with the upstream cases, including the long-line and backtracking guards (`a_rejected_key_…`, `any_google_api_error_…`, `other_lines_and_overlong_lines_…`) |
| Quota notices are usage limits with an absolute reset ("Resets in 2h30m0s", "retry in 56.5s") | `antigravity-quota-notice.ts` + `.test.ts`, `shared/.../antigravity-quota-words.ts`, `agent-session-usage-limit.ts` (31-day bound) | Assistant text | **Ported**: "Usage limit reached" card with "Resets at …" (`quota_notices_are_usage_limits_…`) |
| `Cloud Code Assist API error (NNN): {json}` prompt errors show Google's message and quota | `antigravity-dialect.ts` `promptErrorDetail`, `promptFailure` | Raw RPC error | **Ported**: `AcpDialect::prompt_failure` (`cloud_code_errors_name_googles_sentence_and_their_quota`) |
| "Model produced invalid output." retry notices | `antigravity-dialect.ts` `providerRetry` | Assistant text | **Ported** as a warning notice, not reply text |
| Command tool field spellings (`CommandLine`, `Cwd`, `combinedOutput`, `exit_code`) | `antigravity-dialect.ts` `normalizeToolUpdate` | Shown raw | **Ported** (`command_fields_are_normalized_…`, `antigravity_withholds_logout_and_normalizes_command_tools`) |
| `/logout` withheld (it signs out every chat on the host) | `withheldCommands: ['logout']` | Offered | **Ported** |
| Effort levels `none` and `minimal` in `<family>-<level>` ids | `shared/.../agent-session-option-catalog-antigravity.ts` | Only `low`…`max` split | **Ported** in `split_effort_suffix` |
| Live model and thinking choices, brain-log subagent hydration | `antigravity-dialect.ts` `familyEfforts`; Orca has no brain-log reader | Live options; `antigravity_subagents.rs` | **Parity** for options. Brain-log hydration is Cabin-only and is unchanged |
| `interaction_` permission requests are questions, never auto-approved; Allow-Always security warnings shown | `questionRequest`, `warnedApproval` | Standard approval card | **Open**: needs a question/approval presentation hook in `mod.rs::permission`. No agy capture of either frame is in the repository, and Cabin's rule is to work from captured frames |
| Session lost after a failed rebuild (`Session not found: <id>`) | `sessionLost`, `sessionLostNotice` | Raw RPC error on every later prompt | **Partial**: the prompt error now says the session was lost and to restart the chat, which reopens into `session/new` with a notice. Swapping sessions in place mid-chat is open: `AcpSession` holds one native session |

## OpenCode v2 (`opencode2 acp`, pinned 2.3.2)

| Behavior | Orca source and test | Cabin before | Outcome and verification |
|---|---|---|---|
| Child-session updates routed to subagents; settlement on foreground and background completion | `opencode-child-sessions.ts`, fixtures `opencode-v2-subagent-{foreground,background,close,stop}.jsonl` | `dialect::opencode_child_update`, `child_settlement` | **Parity**: Cabin's recorded fixtures `fixtures/opencode-2.3.2/subagents.jsonl` (`view::tests::opencode_background_subagents_finish_when_the_parent_moves_on`) |
| Shell output in `rawOutput.metadata` | `opencode-dialect.ts` `normalizeToolUpdate` | Lost when the tool sent only `metadata.output` | **Ported** (`command_fields_are_normalized_…`) |
| Manual `/compact` marker `_meta["opencode/compaction"]` | `compactionUpdate` | Ignored | **Ported** to `compaction_update` (`an_opencode_compaction_marker_shows_as_compaction`) |
| Retry notices `_meta["opencode/retry"]` | `providerRetry` | Ignored | **Ported** as a warning notice |
| `provider.quota`/`provider.rate-limit` prompt errors with `resetsAt`/`retryAfterMs`; billing refusals have no reset | `promptFailure`, `NON_RESET_QUOTA_FAILURES` | Raw RPC error | **Ported** (`opencode_prompt_failures_separate_limits_billing_and_local_refusals`) |
| `session/load` refused for another folder (`-32602`, `{sessionId,cwd}`) | `sessionInOtherFolder`, fixture `opencode-v2-reopen.jsonl` | Generic "could not reopen" | **Ported**: `reopen_refusal` names the folder |
| Denial and stop | fixtures `opencode-v2-deny.jsonl`, `opencode-v2-stop.jsonl` | `fixtures/opencode-2.3.2/perm.jsonl`, `steer.jsonl` | **Parity** for denial; stop is exercised by `core/tests/live_opencode.rs` |
| Stopping one child session (`session/close`) | `childSessionStop` | Not offered | **Open**: requires a new per-subagent stop control in the UI and IPC |

## Claude Code (`claude-agent-acp`)

| Behavior | Orca source | Cabin | Outcome |
|---|---|---|---|
| `ExitPlanMode` is a real plan decision with the adapter's choices; the build mode after approval follows the choice | `claude/structured/permissions/claude-plan-approval-mode.ts` | The adapter's options are rendered and `Client::notification` adopts the mode the agent reports (`permission_from`) | **Parity** |
| Parent tool identity and child transcripts | `claude/structured/journal/` | `ClaudeDialect::child_scope_hint` (`parentToolUseId`) | **Parity** |
| Async task settlement | `claude/structured/turns/` | `async_task_*` → `ChatAsyncTask` | **Parity** |
| Prompt-suggestion pause, rewind, conversation copy | `claude-prompt-suggestion-pause.ts`, rewind contract | Not exposed by the ACP adapter | **Open**: adapter limit |

Claude Code and its SDK stay out of automated runs.

## Codex (`codex-acp`, pinned 0.108.1)

| Behavior | Orca source | Cabin | Outcome |
|---|---|---|---|
| Plan through `collaboration_mode` | `codex/app-server/codex-app-server-session.ts` | `launch.rs` maps Plan to `collaboration_mode=plan` | **Parity** |
| Model and reasoning effort | app-server `thread/start` | ACP config options (`model`, effort) supplied live | **Parity** |
| Terminal turn and subagent states, delta merging | `codex-agent-message-delta-merging.ts`, `codex-relay-item-continuation.ts` | ACP chunks merge into one segment | **Parity** for what `codex-acp` emits; relay reattach is app-server only (**open**, adapter limit) |

## Pi (`pi-acp`, pinned 0.0.34)

| Behavior | Orca source | Cabin | Outcome |
|---|---|---|---|
| Prompt lifecycle, retries, compaction, extension dialogs | `pi/rpc/rpc-{turns,retry-activity,compaction,extension-dialogs}.ts` | `pi-acp` exposes prompt, cancel, commands and load; retries and dialogs are not forwarded | **Open**: adapter limit; Cabin keeps generic ACP handling |
| `/login` provider choice | `pi/rpc/prompts/` | Login terminal (`agents/pi.rs`) | **Parity** |

## Not changed

No adapter pin changed: none of the ported behavior needed a newer adapter. Live checks for
the new OpenCode paths (compaction marker, retry, other-folder refusal) need a real OpenCode
v2 run (`CABIN_LIVE_OPENCODE=1`), which this environment does not have.
