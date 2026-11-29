//! Provider wording and payload rules ported from Orca's ACP dialects.
//!
//! Source: <https://github.com/stablyai/orca/tree/aa7691f73aa8a758b11a862f4bfc41e8213ff783>
//! (`src/main/acp/acp-dialects/{antigravity-dialect,antigravity-executor-error,
//! antigravity-quota-notice,acp-reply-notice-failure,opencode-dialect}.ts`,
//! `src/shared/agent-accounts/antigravity/antigravity-quota-words.ts` and
//! `src/shared/agent-session/failures/agent-session-usage-limit.ts`).
//!
//! Copyright (c) 2026 Lovecast Inc. Used under the MIT License:
//!
//! Permission is hereby granted, free of charge, to any person obtaining a copy
//! of this software and associated documentation files (the "Software"), to deal
//! in the Software without restriction, including without limitation the rights
//! to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
//! copies of the Software, and to permit persons to whom the Software is
//! furnished to do so, subject to the following conditions: The above copyright
//! notice and this permission notice shall be included in all copies or
//! substantial portions of the Software. THE SOFTWARE IS PROVIDED "AS IS",
//! WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED.
//!
//! The regular expressions are rewritten as explicit parsers (no new
//! dependency); the tests reuse the upstream cases.

use serde_json::{Map, Value, json};

/// Past this, a reset time is not one a person waits for.
const MAX_RESET_WAIT_MS: i64 = 31 * 24 * 60 * 60 * 1000;
const WARNING: &str = "\u{26a0}";

/// A turn that a provider ended as failed, with the reason in readable words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TurnFailure {
    /// The sentence shown first.
    pub detail: String,
    /// The provider's raw words, kept for support.
    pub frame: Option<String>,
    /// The provider reported a usage or rate limit.
    pub usage_limit: bool,
    /// Unix milliseconds when the limit resets, when the provider said.
    pub resets_at: Option<i64>,
}

impl TurnFailure {
    /// The same failure as an ACP `notice` update the view already renders.
    pub(super) fn notice(&self) -> Value {
        let mut description = String::new();
        if let Some(resets_at) = self.resets_at {
            description.push_str(&format!("Resets at {}.", format_reset(resets_at)));
        }
        if let Some(frame) = &self.frame {
            if !description.is_empty() {
                description.push_str("\n\n");
            }
            description.push_str(frame);
        }
        json!({
            "sessionUpdate": "notice",
            "severity": "error",
            "title": self.detail,
            "description": description,
            "_meta": {"cabin/turnFailure": {
                "usageLimit": self.usage_limit,
                "resetsAt": self.resets_at,
            }},
        })
    }
}

fn format_reset(at: i64) -> String {
    chrono::DateTime::from_timestamp_millis(at)
        .map(|time| time.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| at.to_string())
}

/// A reset time worth saying: positive and within a month of `now`.
pub(super) fn usage_limit_resets_at(value: Option<i64>, now: i64) -> Option<i64> {
    value.filter(|value| *value > 0 && value - now <= MAX_RESET_WAIT_MS)
}

// ----------------------------------------------------------- Antigravity

/// `ANTIGRAVITY_QUOTA_WORDS`: words that name an exhausted quota.
pub(super) fn antigravity_quota_words(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "individual quota reached",
        "exhausted your quota on this model",
        "exhausted your capacity on this model",
        "resource_exhausted",
        "exceeded your current quota",
        "quota exceeded for",
        "usage limit reached",
    ]
    .iter()
    .any(|words| lower.contains(words))
}

/// A reply chunk that is wholly agy's notice that the account or model ran out of quota.
pub(super) fn is_antigravity_quota_notice(text: &str) -> bool {
    if text.len() > 2048 {
        return false;
    }
    let line = text.trim();
    if line.contains('\n') {
        return false;
    }
    let Some(rest) = line.strip_prefix(WARNING).map(str::trim_start) else {
        return false;
    };
    ["Individual quota reached", "You have exhausted your quota on this model", "You have exhausted your capacity on this model"]
        .iter()
        .any(|lead| {
            rest.strip_prefix(lead)
                .is_some_and(|after| !after.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        })
}

fn unit_ms(unit: &str) -> Option<f64> {
    let unit = unit.to_ascii_lowercase();
    Some(match unit.as_str() {
        "ms" | "millisecond" | "milliseconds" => 1.0,
        "d" | "day" | "days" => 86_400_000.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3_600_000.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 60_000.0,
        "s" | "sec" | "secs" | "second" | "seconds" => 1_000.0,
        _ => return None,
    })
}

/// The wait after "resets in", "reset after" or "retry in", in ms.
pub(super) fn antigravity_quota_wait_ms(text: &str) -> Option<i64> {
    let lower = text.to_ascii_lowercase();
    let start = ["resets in", "reset in", "resets after", "reset after", "retry in"]
        .iter()
        .filter_map(|lead| {
            lower.find(lead).filter(|at| {
                *at == 0 || !lower.as_bytes()[at - 1].is_ascii_alphanumeric()
            }).map(|at| at + lead.len())
        })
        .min()?;
    let mut rest = text[start..].trim_start();
    let (mut total, mut parts) = (0.0f64, 0);
    while parts < 6 {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if digits == 0 {
            break;
        }
        let Ok(number) = rest[..digits].parse::<f64>() else { break };
        let after = rest[digits..].trim_start();
        let letters = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len());
        // A unit is the whole run of letters: "2h30m0s", "3 hours", not "2hx".
        let Some(ms) = unit_ms(&after[..letters]) else { break };
        let unit_len = letters;
        total += number * ms;
        parts += 1;
        rest = after[unit_len..].trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest).trim_start();
        rest = rest.strip_prefix("and").map(str::trim_start).unwrap_or(rest);
    }
    (parts > 0 && total.is_finite()).then(|| total.round() as i64)
}

/// A quota failure: a usage limit whose relative reset is made absolute against `at`.
pub(super) fn antigravity_quota_failure(words: &str, at: i64) -> Option<(bool, Option<i64>)> {
    if !antigravity_quota_words(words) {
        return None;
    }
    let resets_at = antigravity_quota_wait_ms(words)
        .and_then(|wait| usage_limit_resets_at(Some(at + wait), at));
    Some((true, resets_at))
}

/// agy's executor-error line for a Google API error: Google's sentence first,
/// the whole line broken at its Status and Details underneath.
pub(super) fn antigravity_executor_error_words(notice: &str) -> Option<(String, String)> {
    const LEAD: &str = "\u{26a0} agent executor error: ";
    if notice.len() > 16_384 || notice.contains('\n') || !notice.starts_with(LEAD) {
        return None;
    }
    // `Error NNN, Message: ` after the lead.
    let (code_at, code) = notice.match_indices("Error ").find_map(|(at, _)| {
        let code = notice.get(at + 6..at + 9)?;
        (code.chars().all(|c| c.is_ascii_digit())
            && notice[at + 9..].starts_with(", Message: "))
        .then_some((at, code))
    })?;
    let message_at = code_at + 9 + ", Message: ".len();
    // The first `, Status: STATUS` that ends the line or leads `, Details: `.
    let (status_at, status, details) =
        notice[message_at..].match_indices(", Status: ").find_map(|(at, _)| {
            let at = message_at + at;
            let rest = &notice[at + 10..];
            let len = rest
                .find(|c: char| !(c.is_ascii_uppercase() || c == '_'))
                .unwrap_or(rest.len());
            if len == 0 {
                return None;
            }
            let after = &rest[len..];
            if after.is_empty() {
                Some((at, &rest[..len], None))
            } else {
                after
                    .strip_prefix(", Details: ")
                    .map(|details| (at, &rest[..len], Some(details)))
            }
        })?;
    let message = notice[message_at..status_at].trim();
    let lead = &notice[..status_at];
    let key_rejected = details.is_some_and(|details| details.contains("reason:API_KEY_"));
    let detail = if message.is_empty() {
        format!("Google returned error {code} ({status}).")
    } else if key_rejected {
        format!("Google rejected the API key: {message}")
    } else {
        format!("Google returned an error: {message}")
    };
    let mut frame = vec![lead.to_string(), format!("Status: {status}")];
    if let Some(details) = details {
        frame.push(format!("Details: {details}"));
    }
    Some((detail, frame.join("\n")))
}

const REBUILD_FAILED: &str = "Failed to rebuild agent: ";

/// Reply notices that end an agy turn as failed.
fn is_antigravity_turn_failure_notice(text: &str) -> bool {
    let text = text.trim();
    let single = !text.contains('\n');
    let warned = |rest: &str| {
        text.strip_prefix(WARNING)
            .map(str::trim_start)
            .and_then(|line| line.strip_prefix(rest))
            .is_some()
    };
    (single && (warned("UNAUTHENTICATED (code 401): ") || warned("agent executor error: ")))
        || text == "API key not valid. Please pass a valid API key."
        || (single && text.starts_with("Agent execution error: failed to create Gemini client: "))
        || text.starts_with(&format!(
            "Agent connection was lost and could not be re-established: {REBUILD_FAILED}"
        ))
        || is_antigravity_quota_notice(text)
}

/// A reply chunk that is wholly agy's own failure notice, as the turn's failure.
pub(super) fn antigravity_reply_failure(text: &str, at: i64) -> Option<TurnFailure> {
    if !is_antigravity_turn_failure_notice(text) {
        return None;
    }
    let notice = text.trim();
    let words = antigravity_executor_error_words(notice);
    let quota = antigravity_quota_failure(notice, at);
    let (detail, frame) = match (words, quota.is_some()) {
        (Some((detail, frame)), _) => (detail, Some(frame)),
        (None, true) => (
            notice.trim_start_matches(WARNING).trim_start().to_string(),
            None,
        ),
        (None, false) => (notice.to_string(), None),
    };
    Some(TurnFailure {
        detail,
        frame,
        usage_limit: quota.is_some(),
        resets_at: quota.and_then(|(_, resets)| resets),
    })
}

/// agy 1.5+ retries an empty model reply, sending this text each time.
pub(super) fn antigravity_retry_notice(text: &str) -> Option<&'static str> {
    let rest = text.trim().strip_prefix(WARNING)?.trim_start();
    (rest == "Model produced invalid output.").then_some("Model produced invalid output.")
}

/// A session agy dropped because it could not rebuild its agent.
pub(super) fn antigravity_session_lost(words: &str, session_id: &str) -> bool {
    words == format!("Session not found: {session_id}") || words.starts_with(REBUILD_FAILED)
}

/// The readable sentence inside a Cloud Code Assist API error.
pub(super) fn antigravity_prompt_error_detail(text: &str) -> Option<String> {
    let rest = text.strip_prefix("Cloud Code Assist API error (")?;
    let (code, body) = rest.split_once("):")?;
    if code.len() != 3 || !code.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let parsed: Value = serde_json::from_str(body.trim()).ok()?;
    parsed
        .pointer("/error/message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
}

/// agy's command tool reports its fields under several spellings; normalize
/// them to `command`/`cwd` and `stdout`/`exitCode`.
pub(super) fn antigravity_normalize_tool(update: &Value) -> Option<Value> {
    let first = |value: &Value, keys: &[&str]| {
        keys.iter()
            .find_map(|key| value.get(*key).filter(|v| v.is_string()).cloned())
    };
    let input = &update["rawInput"];
    let output = &update["rawOutput"];
    let command = first(input, &["CommandLine", "command_line", "commandLine"]);
    let cwd = first(input, &["Cwd", "WorkingDirectory", "working_dir", "workingDir", "cwd"]);
    let stdout = first(output, &["combinedOutput", "combined_output"]);
    let exit = ["exitCode", "exit_code"]
        .iter()
        .find_map(|key| output.get(*key).filter(|v| v.is_i64()).cloned());
    if command.is_none() && stdout.is_none() && exit.is_none() {
        return None;
    }
    let mut next = update.clone();
    if let Some(command) = command {
        let mut raw = Map::new();
        raw.insert("command".into(), command);
        if let Some(cwd) = cwd {
            raw.insert("cwd".into(), cwd);
        }
        next["rawInput"] = Value::Object(raw);
    }
    if stdout.is_some() || exit.is_some() {
        let mut raw = Map::new();
        if let Some(stdout) = stdout {
            raw.insert("stdout".into(), stdout);
        }
        if let Some(exit) = exit {
            raw.insert("exitCode".into(), exit);
        }
        next["rawOutput"] = Value::Object(raw);
    }
    Some(next)
}

// -------------------------------------------------------------- OpenCode

/// OpenCode reports shell output under `rawOutput.metadata`; copy it to the
/// shared `stdout`/`exitCode` fields unless they are already present.
pub(super) fn opencode_normalize_tool(update: &Value) -> Option<Value> {
    let raw = update["rawOutput"].as_object()?;
    let output = raw
        .get("output")
        .and_then(Value::as_str)
        .or_else(|| raw.get("metadata")?.get("output")?.as_str());
    let shared_output = ["stdout", "stderr", "output_for_prompt"]
        .iter()
        .any(|key| raw.contains_key(*key));
    let shared_exit = raw.contains_key("exitCode") || raw.contains_key("exit_code");
    let exit = raw
        .get("metadata")
        .and_then(|meta| meta.get("exit"))
        .filter(|exit| exit.is_i64())
        .cloned();
    let add_output = output.is_some() && !shared_output;
    let add_exit = exit.is_some() && !shared_exit;
    if !add_output && !add_exit {
        return None;
    }
    let mut next = update.clone();
    if add_output {
        next["rawOutput"]["stdout"] = json!(output);
    }
    if add_exit {
        next["rawOutput"]["exitCode"] = exit.unwrap_or(Value::Null);
    }
    Some(next)
}

/// Without the client's compaction capability OpenCode marks a manual
/// `/compact` in `_meta["opencode/compaction"]`; turn it into the standard
/// `compaction_update`.
pub(super) fn opencode_compaction(update: &Value) -> Option<Value> {
    if update["sessionUpdate"] != "session_info_update" {
        return None;
    }
    let marker = update.pointer("/_meta/opencode~1compaction")?;
    let status = marker["status"].as_str()?;
    let id = marker["messageId"].as_str()?;
    if marker["reason"] != "manual" || !matches!(status, "started" | "completed" | "failed") {
        return None;
    }
    let mut compaction = json!({"sessionUpdate": "compaction_update", "compactionId": id});
    if status != "failed" {
        compaction["status"] = json!(if status == "started" { "in_progress" } else { status });
        return Some(compaction);
    }
    let error_type = marker.pointer("/error/type").and_then(Value::as_str);
    let message = marker.pointer("/error/message").and_then(Value::as_str);
    if matches!(error_type, Some("aborted" | "compaction.interrupted")) {
        compaction["status"] = json!("cancelled");
        return Some(compaction);
    }
    compaction["status"] = json!("failed");
    // A defect's multi-line cause stays out of the timeline.
    let defect = error_type == Some("compaction.failed") && message.is_some_and(|m| m.contains('\n'));
    if let Some(message) = message.filter(|message| !message.is_empty() && !defect) {
        compaction["error"] = json!(message);
    }
    Some(compaction)
}

/// OpenCode's scheduled retry of a failed model call, as a warning notice.
/// `Some(None)` when the next step started (the retry is over).
pub(super) fn opencode_retry(update: &Value) -> Option<Option<Value>> {
    if update["sessionUpdate"] != "session_info_update" {
        return None;
    }
    let meta = update["_meta"].as_object()?;
    let retry = meta.get("opencode/retry")?;
    if retry.is_null() {
        return Some(None);
    }
    let attempt = retry["attempt"].as_u64();
    let cause = retry
        .pointer("/error/message")
        .and_then(Value::as_str)
        .unwrap_or("The model provider failed");
    let limited = retry.pointer("/error/type").and_then(Value::as_str) == Some("provider.rate-limit");
    let title = match attempt {
        Some(attempt) => format!("Retrying the model call (attempt {attempt})"),
        None => "Retrying the model call".to_string(),
    };
    Some(Some(json!({
        "sessionUpdate": "notice",
        "severity": "warning",
        "title": title,
        "description": if limited { format!("Rate limited: {cause}") } else { cause.to_string() },
        "_meta": {"cabin/retry": true},
    })))
}

const NON_RESET_QUOTA_WORDS: &[&str] = &[
    "insufficient balance",
    "insufficient account funds",
    "credit limit exceeded",
    "payment required",
    "account invoice is overdue",
    "billing_error",
    "please add or update your payment method to continue",
    "package has expired",
    "your current subscription plan does not yet include access to",
];

const PROVIDER_ERRORS: &[&str] = &[
    "APIError",
    "provider.error",
    "provider.rate-limit",
    "provider.quota",
    "provider.chatgpt-limit",
    "provider.free-limit",
    "provider.budget-limit",
    "provider.model-budget-limit",
    "provider.go-limit",
    "provider.transport",
    "provider.internal",
    "provider.invalid-output",
    "provider.invalid-request",
    "provider.unknown",
    "provider.timeout",
];

/// An OpenCode `session/prompt` error: a usage limit with its reset, or a
/// provider failure without one. `None` for OpenCode's own refusals.
pub(super) fn opencode_prompt_failure(message: &str, data: Option<&Value>, at: i64) -> Option<TurnFailure> {
    let data = data?;
    let name = data["errorName"].as_str()?;
    let billing = data["status"].as_i64() == Some(402)
        || NON_RESET_QUOTA_WORDS
            .iter()
            .any(|words| message.to_lowercase().contains(words));
    if matches!(name, "provider.quota" | "provider.rate-limit") && !billing {
        let reset = data["resetsAt"]
            .as_i64()
            .or_else(|| data["retryAfterMs"].as_i64().filter(|ms| *ms >= 0).map(|ms| at + ms));
        return Some(TurnFailure {
            detail: format!("The model provider's usage limit was reached: {message}"),
            frame: None,
            usage_limit: true,
            resets_at: usage_limit_resets_at(reset, at),
        });
    }
    (data["service"] == "session" && PROVIDER_ERRORS.contains(&name)).then(|| TurnFailure {
        detail: format!("The model provider failed: {message}"),
        frame: None,
        usage_limit: false,
        resets_at: None,
    })
}

/// OpenCode 2 refuses `session/load` outside the session's folder with
/// exactly `{sessionId, cwd}`; the timeline can name the real reason.
pub(super) fn opencode_session_in_other_folder(code: i64, data: Option<&Value>, session: &str, cwd: &str) -> bool {
    let Some(data) = data.and_then(Value::as_object) else {
        return false;
    };
    code == -32602
        && data.len() == 2
        && data.get("sessionId").and_then(Value::as_str) == Some(session)
        && data.get("cwd").and_then(Value::as_str) == Some(cwd)
}

#[cfg(test)]
#[path = "provider_rules_tests.rs"]
mod tests;
