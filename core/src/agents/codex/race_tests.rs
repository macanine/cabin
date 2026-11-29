//! Deterministic account and quota races: each test stops a read at a
//! precise point, changes the account state, then lets the read finish.
use super::*;
use crate::paths::AppPaths;
use crate::store::Store;
use crate::system::fake::FakeSystem;
use std::sync::Arc;

fn token(email: &str, account: &str, plan: &str) -> String {
    let payload = json!({
        "email": email,
        "https://api.openai.com/auth": {"chatgpt_account_id": account, "chatgpt_plan_type": plan}
    });
    format!(
        "{}.{}.sig",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"{}"),
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string())
    )
}

fn auth(email: &str, account: &str, plan: &str, refresh: &str) -> String {
    let token = token(email, account, plan);
    json!({"auth_mode": "chatgpt", "tokens": {"access_token": token, "id_token": token,
        "refresh_token": refresh, "account_id": account}})
    .to_string()
}

fn context(dir: &Path) -> Context {
    Context {
        paths: AppPaths::new(dir.join("data"), dir.join("home")),
        store: Arc::new(Store::in_memory().unwrap()),
        system: Arc::new(FakeSystem::default()),
    }
}

fn reading(email: &str, used: u32) -> Reading {
    let value = json!({"rateLimits": {"planType": "plus", "primary": {"usedPercent": used,
        "windowDurationMins": 300, "resetsAt": 1_900_000_000}},
        "rateLimitResetCredits": {"availableCount": 1, "credits": [{"id": "card-1",
            "resetType": "codexRateLimits", "status": "available"}]}});
    Reading {
        email: Some(email.into()),
        plan: Some("plus".into()),
        quota: quota_value(&value, None, None),
    }
}

fn failed_reading(email: &str) -> Reading {
    Reading {
        email: Some(email.into()),
        plan: None,
        quota: quota_value(&Value::Null, None, Some("app-server timed out".into())),
    }
}

/// Account A is signed in; B is saved.
fn two_accounts(dir: &Path) -> (Context, String, String) {
    let ctx = context(dir);
    fs::create_dir_all(codex_home(&ctx)).unwrap();
    fs::write(auth_path(&ctx), auth("a@example.com", "acct-a", "plus", "r-a1")).unwrap();
    let listed = import_account(
        &ctx,
        Some(auth("b@example.com", "acct-b", "pro", "r-b1")),
        false,
    )
    .unwrap();
    let id = |email: &str| {
        listed
            .accounts
            .iter()
            .find(|account| account.email.as_deref() == Some(email))
            .unwrap()
            .id
            .clone()
    };
    (ctx, id("a@example.com"), id("b@example.com"))
}

fn stored_quota(ctx: &Context, id: &str) -> Option<CodexQuota> {
    read_index(ctx)
        .unwrap()
        .accounts
        .into_iter()
        .find(|account| account.id == id)
        .and_then(|account| account.quota)
}

#[test]
fn a_reading_for_a_that_returns_after_switching_to_b_is_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, a, b) = two_accounts(dir.path());
    let before = accounts(&ctx).unwrap().generation;
    // A's read is in flight when the user switches to B.
    let shown = refresh_quota_with(&ctx, |ctx| {
        switch_account(ctx, &b).unwrap();
        Ok(reading("a@example.com", 40))
    })
    .unwrap();
    assert_eq!(shown.active_account_id.as_deref(), Some(b.as_str()));
    assert!(shown.generation > before);
    assert_eq!(shown.quota, None, "A's reading must not appear as B's");
    assert_eq!(stored_quota(&ctx, &a), None, "A's late reading is not kept");
    assert_eq!(stored_quota(&ctx, &b), None);
    // B's own reading is kept and attributed to B.
    let shown = refresh_quota_with(&ctx, |_| Ok(reading("b@example.com", 7))).unwrap();
    let quota = shown.quota.unwrap();
    assert_eq!(quota.account_id.as_deref(), Some(b.as_str()));
    assert_eq!(quota.windows[0].used_percent, 7);
}

#[test]
fn signing_out_during_a_refresh_discards_it() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, a, _) = two_accounts(dir.path());
    let shown = refresh_quota_with(&ctx, |ctx| {
        fs::remove_file(auth_path(ctx)).unwrap();
        Ok(reading("a@example.com", 40))
    })
    .unwrap();
    assert_eq!(shown.active_account_id, None);
    assert_eq!(shown.quota, None);
    assert_eq!(stored_quota(&ctx, &a), None);
}

#[test]
fn concurrent_refreshes_that_finish_out_of_order_keep_the_newer_reading() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, a, _) = two_accounts(dir.path());
    let (older, newer) = {
        let lock = consistency::lock(&ctx).unwrap();
        let older = consistency::capture(&ctx, &lock).unwrap().unwrap();
        let newer = consistency::capture(&ctx, &lock).unwrap().unwrap();
        (older, newer)
    };
    let lock = consistency::lock(&ctx).unwrap();
    assert_eq!(
        consistency::commit(&ctx, &lock, &newer, reading("a@example.com", 50)).unwrap(),
        consistency::Commit::Applied
    );
    assert_eq!(
        consistency::commit(&ctx, &lock, &older, reading("a@example.com", 10)).unwrap(),
        consistency::Commit::Superseded("a newer reading was already kept")
    );
    assert_eq!(stored_quota(&ctx, &a).unwrap().windows[0].used_percent, 50);
}

#[test]
fn token_rotation_for_the_same_identity_keeps_the_reading_and_the_account() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, a, _) = two_accounts(dir.path());
    let before = accounts(&ctx).unwrap();
    let shown = refresh_quota_with(&ctx, |ctx| {
        // Codex rotated the refresh token (and the plan moved to pro).
        fs::write(auth_path(ctx), auth("a@example.com", "acct-a", "pro", "r-a2")).unwrap();
        Ok(reading("a@example.com", 33))
    })
    .unwrap();
    assert_eq!(shown.generation, before.generation);
    assert_eq!(shown.accounts.len(), 2, "a rotation is not a new account");
    assert_eq!(shown.active_account_id.as_deref(), Some(a.as_str()));
    assert_eq!(shown.quota.unwrap().windows[0].used_percent, 33);
    let saved = fs::read_to_string(account_path(&ctx, &a)).unwrap();
    assert!(saved.contains("r-a2"), "the rotated token is saved for A");
}

#[test]
fn a_failed_read_keeps_the_last_good_reading_marked_stale() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, _, _) = two_accounts(dir.path());
    let good = refresh_quota_with(&ctx, |_| Ok(reading("a@example.com", 20)))
        .unwrap()
        .quota
        .unwrap();
    assert!(!good.stale && good.observed_at.is_some());
    let kept = refresh_quota_with(&ctx, |_| Ok(failed_reading("a@example.com")))
        .unwrap()
        .quota
        .unwrap();
    assert!(kept.stale);
    assert_eq!(kept.error.as_deref(), Some("app-server timed out"));
    assert_eq!(kept.windows[0].used_percent, 20);
    assert_eq!(kept.observed_at, good.observed_at, "the reading's own time is kept");
}

#[test]
fn a_failure_between_native_activation_and_publication_restores_a() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, a, b) = two_accounts(dir.path());
    let before = accounts(&ctx).unwrap().generation;
    consistency::FAIL_PUBLISH.with(|fail| fail.set(true));
    assert!(switch_account(&ctx, &b).is_err());
    let live = read_auth(&auth_path(&ctx)).unwrap().unwrap();
    assert_eq!(live.email.as_deref(), Some("a@example.com"));
    let shown = accounts(&ctx).unwrap();
    assert_eq!(shown.active_account_id.as_deref(), Some(a.as_str()));
    assert_eq!(shown.generation, before);
}

#[test]
fn an_exit_after_native_activation_is_adopted_from_auth_json() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, _, b) = two_accounts(dir.path());
    let before = accounts(&ctx).unwrap().generation;
    // auth.json was written for B; the index still names A.
    fs::write(auth_path(&ctx), fs::read(account_path(&ctx, &b)).unwrap()).unwrap();
    let shown = accounts(&ctx).unwrap();
    assert_eq!(shown.active_account_id.as_deref(), Some(b.as_str()));
    assert!(shown.generation > before);
}

#[test]
fn a_reset_card_is_spent_only_for_the_verified_account() {
    let dir = tempfile::tempdir().unwrap();
    let (ctx, a, b) = two_accounts(dir.path());
    // The CLI signs in to B outside Cabin while the card is checked.
    let mut calls = 0;
    let error = use_reset_card_with(
        &ctx,
        "card-1",
        true,
        |ctx| {
            calls += 1;
            fs::write(auth_path(ctx), fs::read(account_path(ctx, &b)).unwrap()).unwrap();
            Ok(reading("a@example.com", 100))
        },
        |_, _| panic!("no card may be spent after the account changed"),
    )
    .unwrap_err();
    assert!(error.to_string().contains("account changed"), "{error}");
    assert_eq!(calls, 1);
    assert_eq!(stored_quota(&ctx, &a), None);

    // A switch requested meanwhile waits until the card is spent for B.
    let ctx = Arc::new(ctx);
    let switched = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let result = use_reset_card_with(
        &ctx,
        "card-1",
        true,
        |_| Ok(reading("b@example.com", 100)),
        |ctx_inner, requests| {
            assert_eq!(requests[0].0, "account/read");
            assert_eq!(requests[1].1["creditId"], "card-1");
            let (ctx2, a2, flag) = (ctx.clone(), a.clone(), switched.clone());
            let handle = std::thread::spawn(move || {
                switch_account(&ctx2, &a2).unwrap();
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            std::thread::sleep(Duration::from_millis(100));
            assert!(
                !switched.load(std::sync::atomic::Ordering::SeqCst),
                "the switch must wait for the reset"
            );
            let live = read_auth(&auth_path(ctx_inner)).unwrap().unwrap();
            assert_eq!(live.email.as_deref(), Some("b@example.com"));
            std::mem::forget(handle);
            Ok(vec![
                Ok(json!({"account": {"email": "b@example.com"}})),
                Ok(json!({"outcome": "reset"})),
            ])
        },
    )
    .unwrap();
    assert_eq!(result.outcome, "reset");
    for _ in 0..50 {
        if switched.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(switched.load(std::sync::atomic::Ordering::SeqCst));
}
