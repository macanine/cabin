//! Cases ported from Orca's `antigravity-executor-error.test.ts`,
//! `antigravity-quota-notice.test.ts` and `opencode-dialect` fixtures.
use super::*;

const AT: i64 = 1_795_694_400_000; // 2026-11-26T12:00:00Z
const HOUR: i64 = 3_600_000;
const KEY_DETAILS: &str = "[map[@type:type.googleapis.com/google.rpc.ErrorInfo domain:googleapis.com metadata:map[service:generativelanguage.googleapis.com] reason:API_KEY_INVALID] map[@type:type.googleapis.com/google.rpc.LocalizedMessage locale:en-US message:API key not valid. Please pass a valid API key.]]";

fn key_rejected() -> String {
    format!("⚠ agent executor error: generating and executing: Error 400, Message: API key not valid. Please pass a valid API key., Status: INVALID_ARGUMENT, Details: {KEY_DETAILS}")
}

#[test]
fn a_rejected_key_leads_with_googles_sentence_and_keeps_the_line() {
    let (detail, frame) = antigravity_executor_error_words(&key_rejected()).unwrap();
    assert_eq!(detail, "Google rejected the API key: API key not valid. Please pass a valid API key.");
    assert_eq!(
        frame,
        format!("⚠ agent executor error: generating and executing: Error 400, Message: API key not valid. Please pass a valid API key.\nStatus: INVALID_ARGUMENT\nDetails: {KEY_DETAILS}")
    );
    let expired = key_rejected().replace("API_KEY_INVALID", "API_KEY_EXPIRED");
    assert!(antigravity_executor_error_words(&expired).unwrap().0.starts_with("Google rejected the API key: "));
}

#[test]
fn any_google_api_error_reads_the_same_with_or_without_details() {
    assert_eq!(
        antigravity_executor_error_words("⚠ agent executor error: generating and executing: Error 500, Message: The service is currently unavailable., Status: UNAVAILABLE, Details: []"),
        Some((
            "Google returned an error: The service is currently unavailable.".into(),
            "⚠ agent executor error: generating and executing: Error 500, Message: The service is currently unavailable.\nStatus: UNAVAILABLE\nDetails: []".into()
        ))
    );
    assert_eq!(
        antigravity_executor_error_words("⚠ agent executor error: generating and executing: Error 401, Message: , Status: UNAUTHENTICATED"),
        Some((
            "Google returned error 401 (UNAUTHENTICATED).".into(),
            "⚠ agent executor error: generating and executing: Error 401, Message: \nStatus: UNAUTHENTICATED".into()
        ))
    );
    let consumer = "\u{26a0} agent executor error: generating and executing: Error 403, Message: Method doesn't allow unregistered callers. Please use API Key or other form of API consumer identity to call this API., Status: PERMISSION_DENIED, Details: []";
    assert_eq!(
        antigravity_executor_error_words(consumer).unwrap().0,
        "Google returned an error: Method doesn't allow unregistered callers. Please use API Key or other form of API consumer identity to call this API."
    );
}

#[test]
fn other_lines_and_overlong_lines_are_not_parsed() {
    let long = format!("\u{26a0} agent executor error: {}Status: B", "Error 400, Message: , Status: A, ".repeat(2_000));
    assert_eq!(antigravity_executor_error_words(&long), None);
    assert_eq!(antigravity_executor_error_words("⚠ agent executor error: failed to create Gemini client: failed to find default credentials"), None);
    assert_eq!(antigravity_executor_error_words("API key not valid. Please pass a valid API key."), None);
    let started = std::time::Instant::now();
    let lead = "\u{26a0} agent executor error: ";
    for unit in ["Error 400, Message: ", ", Status: A", ", Status: ", "Error 4"] {
        let line = format!("{lead}{}x", unit.repeat((16_000 - lead.len()) / unit.len()));
        let _ = antigravity_executor_error_words(&line);
    }
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
}

fn limit_of(text: &str) -> Option<Option<i64>> {
    antigravity_reply_failure(text, AT).and_then(|failure| failure.usage_limit.then_some(failure.resets_at))
}

#[test]
fn quota_notices_are_usage_limits_resetting_when_they_say_and_nothing_else_is() {
    let individual = "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in";
    assert_eq!(limit_of(&format!("\n{individual} 2h30m0s.\n")), Some(Some(AT + 5 * HOUR / 2)));
    assert_eq!(limit_of(&format!("\n{individual} 4 hours, 5 minutes.\n")), Some(Some(AT + 4 * HOUR + 5 * 60_000)));
    assert_eq!(limit_of("\n⚠ You have exhausted your quota on this model.\n"), Some(None));
    assert_eq!(
        limit_of("⚠ agent executor error: generating and executing: Error 429, Message: You exceeded your current quota, please check your plan and billing details. Please retry in 56.5s., Status: RESOURCE_EXHAUSTED, Details: []"),
        Some(Some(AT + 56_500))
    );
    // The model's own words and other agy notices are not a usage limit.
    assert_eq!(limit_of("Individual quota reached. Resets in 2h."), None);
    assert_eq!(limit_of("⚠ Your app got RESOURCE_EXHAUSTED; retry in 1m."), None);
    assert_eq!(limit_of("⚠ agent executor error: open /tmp/x: disc quota exceeded, Status: INTERNAL"), None);
    // ...but that executor line still fails the turn, in its own words.
    let failure = antigravity_reply_failure("⚠ agent executor error: open /tmp/x: disc quota exceeded, Status: INTERNAL", AT).unwrap();
    assert!(!failure.usage_limit && failure.frame.is_none());
}

#[test]
fn turn_failure_notices_and_retries_are_recognized() {
    for text in [
        "⚠ UNAUTHENTICATED (code 401): token expired",
        "API key not valid. Please pass a valid API key.",
        "Agent execution error: failed to create Gemini client: no credentials",
        "Agent connection was lost and could not be re-established: Failed to rebuild agent: x\ny",
    ] {
        assert!(antigravity_reply_failure(text, AT).is_some(), "{text}");
    }
    assert!(antigravity_reply_failure("Here is the fix for the 401 error.", AT).is_none());
    assert_eq!(antigravity_retry_notice("⚠ Model produced invalid output.\n"), Some("Model produced invalid output."));
    assert_eq!(antigravity_retry_notice("Model produced invalid output."), None);
    assert!(antigravity_session_lost("Session not found: s1", "s1"));
    assert!(antigravity_session_lost("Failed to rebuild agent: oops", "s1"));
    assert!(!antigravity_session_lost("Session not found: s2", "s1"));
}

#[test]
fn cloud_code_errors_name_googles_sentence_and_their_quota() {
    let text = r#"Cloud Code Assist API error (429): {"error":{"code":429,"message":"Individual quota reached. Resets in 1h.","status":"RESOURCE_EXHAUSTED"}}"#;
    assert_eq!(antigravity_prompt_error_detail(text).as_deref(), Some("Individual quota reached. Resets in 1h."));
    assert_eq!(antigravity_quota_failure(text, AT), Some((true, Some(AT + HOUR))));
    assert_eq!(antigravity_prompt_error_detail("Internal error"), None);
}

#[test]
fn command_fields_are_normalized_for_both_providers() {
    let agy = json!({"toolCallId": "t", "rawInput": {"CommandLine": "ls", "Cwd": "/w"}, "rawOutput": {"combinedOutput": "a", "exit_code": 2}});
    let next = antigravity_normalize_tool(&agy).unwrap();
    assert_eq!(next["rawInput"], json!({"command": "ls", "cwd": "/w"}));
    assert_eq!(next["rawOutput"], json!({"stdout": "a", "exitCode": 2}));
    assert!(antigravity_normalize_tool(&json!({"rawInput": {"path": "x"}})).is_none());

    let opencode = json!({"rawOutput": {"output": "ok", "metadata": {"exit": 1, "output": "ok"}}});
    let next = opencode_normalize_tool(&opencode).unwrap();
    assert_eq!(next["rawOutput"]["stdout"], "ok");
    assert_eq!(next["rawOutput"]["exitCode"], 1);
    assert!(opencode_normalize_tool(&json!({"rawOutput": {"stdout": "x", "exitCode": 0, "metadata": {"exit": 0}}})).is_none());
}

#[test]
fn opencode_compaction_markers_and_retries_become_standard_updates() {
    let marker = |status: &str, error: Value| json!({"sessionUpdate": "session_info_update", "_meta": {"opencode/compaction": {"status": status, "messageId": "m1", "reason": "manual", "error": error}}});
    assert_eq!(opencode_compaction(&marker("started", Value::Null)).unwrap()["status"], "in_progress");
    assert_eq!(opencode_compaction(&marker("completed", Value::Null)).unwrap()["status"], "completed");
    assert_eq!(opencode_compaction(&marker("failed", json!({"type": "aborted", "message": "x"}))).unwrap()["status"], "cancelled");
    let failed = opencode_compaction(&marker("failed", json!({"type": "provider", "message": "too long"}))).unwrap();
    assert_eq!((failed["status"].as_str(), failed["error"].as_str()), (Some("failed"), Some("too long")));
    let defect = opencode_compaction(&marker("failed", json!({"type": "compaction.failed", "message": "a\nb"}))).unwrap();
    assert!(defect.get("error").is_none());
    let mut auto = marker("started", Value::Null);
    auto["_meta"]["opencode/compaction"]["reason"] = json!("auto");
    assert!(opencode_compaction(&auto).is_none());

    let retry = json!({"sessionUpdate": "session_info_update", "_meta": {"opencode/retry": {"attempt": 2, "error": {"type": "provider.rate-limit", "message": "slow down"}}}});
    let notice = opencode_retry(&retry).unwrap().unwrap();
    assert_eq!(notice["title"], "Retrying the model call (attempt 2)");
    assert_eq!(notice["description"], "Rate limited: slow down");
    assert_eq!(opencode_retry(&json!({"sessionUpdate": "session_info_update", "_meta": {"opencode/retry": null}})), Some(None));
}

#[test]
fn opencode_prompt_failures_separate_limits_billing_and_local_refusals() {
    let limit = opencode_prompt_failure("Rate limited", Some(&json!({"errorName": "provider.rate-limit", "retryAfterMs": 60_000})), AT).unwrap();
    assert!(limit.usage_limit);
    assert_eq!(limit.resets_at, Some(AT + 60_000));
    let far = opencode_prompt_failure("Quota", Some(&json!({"errorName": "provider.quota", "resetsAt": AT + 40 * 24 * HOUR})), AT).unwrap();
    assert_eq!(far.resets_at, None);
    let billing = opencode_prompt_failure("Payment required", Some(&json!({"errorName": "provider.quota", "service": "session", "status": 402})), AT).unwrap();
    assert!(!billing.usage_limit);
    assert!(opencode_prompt_failure("bad", Some(&json!({"errorName": "session.busy", "service": "session"})), AT).is_none());
    assert!(opencode_prompt_failure("bad", None, AT).is_none());
    assert!(opencode_session_in_other_folder(-32602, Some(&json!({"sessionId": "s", "cwd": "/w"})), "s", "/w"));
    assert!(!opencode_session_in_other_folder(-32602, Some(&json!({"sessionId": "s", "cwd": "/w", "x": 1})), "s", "/w"));
}
