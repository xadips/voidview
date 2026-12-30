use super::*;
use crate::log::{capture_logs, logged};
#[test]
fn forgetting_the_credential_supersedes_a_read_that_began_before_it() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    let release = h.net.script_held(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(
            "000000000000000000000001",
            BRATON_ID,
            1,
        )])),
    );
    let read = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 1);

    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    release.send(()).unwrap();

    assert_eq!(
        h.probe.finish(read),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert_eq!(h.market().link, LinkState::Unlinked);
    assert!(h.orders().is_empty(), "the sign-out's view must survive");
    assert_eq!(h.keyring.token(), None);
}

#[test]
fn linking_another_token_supersedes_a_read_of_the_old_account() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    let release = h.net.script_held(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(
            "000000000000000000000004",
            BRATON_ID,
            1,
        )])),
    );
    let read = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 1);

    h.net
        .script("GET /v2/me", ok_with("{}", "Bearer second-account-token"));
    h.net.script(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(
            "000000000000000000000005",
            BRATON_ID,
            2,
        )])),
    );
    let outcome = h.run(MarketIntent::LinkToken {
        token: Secret::new("second-account-pasted"),
    });
    assert_eq!(outcome, Outcome::Done);
    release.send(()).unwrap();

    assert_eq!(
        h.probe.finish(read),
        Outcome::Failed(IntentError::Cancelled)
    );
    let orders = h.orders();
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].order_id, "000000000000000000000005");
    assert_eq!(h.keyring.token().as_deref(), Some("second-account-token"));
}

#[test]
fn keeping_a_renewed_credential_leaves_a_read_current() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    let first = h.net.script_held(
        "GET /v2/orders/my",
        ok_with(
            &orders_json(&[sell("000000000000000000000001", BRATON_ID, 1)]),
            "Bearer renewed-fake-token",
        ),
    );
    let second = h.net.script_held(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(
            "000000000000000000000001",
            BRATON_ID,
            1,
        )])),
    );
    let a = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 1);
    let b = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 2);

    first.send(()).unwrap();
    assert_eq!(h.probe.finish(a), Outcome::Done);
    assert_eq!(h.keyring.token().as_deref(), Some("renewed-fake-token"));
    second.send(()).unwrap();

    assert_eq!(
        h.probe.finish(b),
        Outcome::Done,
        "the peer read stays current"
    );
    assert_eq!(h.orders().len(), 1);
    assert_eq!(h.keyring.token().as_deref(), Some("renewed-fake-token"));
}

#[test]
fn a_delayed_renewal_cannot_replace_a_newer_token() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    let first = h.net.script_held(
        "GET /v2/orders/my",
        ok_with(&orders_json(&[]), "Bearer first-renewal"),
    );
    let second = h.net.script_held(
        "GET /v2/orders/my",
        ok_with(&orders_json(&[]), "Bearer stale-renewal"),
    );
    let a = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 1);
    let b = h.runtime.dispatch(MarketIntent::RefreshOrders);
    h.net.wait_for("GET /v2/orders/my", 2);
    first.send(()).unwrap();
    assert_eq!(h.probe.finish(a), Outcome::Done);
    second.send(()).unwrap();
    assert_eq!(h.probe.finish(b), Outcome::Done);
    assert_eq!(h.keyring.token().as_deref(), Some("first-renewal"));
}

#[test]
fn a_refused_credential_becomes_a_relink() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    h.net.script("GET /v2/orders/my", status(401));

    assert_eq!(h.refresh(), Outcome::Done);

    assert_eq!(h.market().link, LinkState::NeedsRelink);
    assert_eq!(h.market_health().state, HealthState::Degraded);
}

#[test]
fn a_forbidden_account_refresh_keeps_the_existing_link_and_orders() {
    let mut h = overselling();
    let before = h.orders();
    let fetched_at = h.market().fetched_at;
    let credential = h.keyring.token();
    h.net.script("GET /v2/orders/my", status(403));

    assert_eq!(h.refresh(), market_error(MarketError::Forbidden));
    assert_eq!(h.market().link, LinkState::Linked);
    assert_eq!(h.orders(), before);
    assert_eq!(h.market().fetched_at, fetched_at);
    assert_eq!(h.keyring.token(), credential);
    assert_eq!(h.market_health().state, HealthState::Degraded);
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(
        h.net.tokens("GET /v2/orders/my").last().unwrap(),
        &credential
    );
}

#[test]
fn no_failure_message_carries_a_credential_or_an_address() {
    for error in [
        MarketError::Unreachable,
        MarketError::RateLimited,
        MarketError::Unauthorized,
        MarketError::Forbidden,
        MarketError::Rejected,
        MarketError::SigninUnavailable,
        MarketError::Malformed,
        MarketError::CredentialUnavailable,
    ] {
        let message = failure_message(error);
        assert!(!message.contains('@'), "address-shaped message: {message}");
        assert!(
            !message.contains("eyJ"),
            "a token value in a message: {message}"
        );
        assert!(!message.contains("http"), "a url in a message: {message}");
        assert!(!message.trim().is_empty(), "blank message for {error:?}");
    }
}

#[test]
fn no_runtime_failure_carries_a_credential_or_an_address() {
    capture_logs();
    let email = "player-0001@example.invalid";
    let password = "fake-password-0001";
    let token = "fake-secret-token-0001";
    let mut transcript = String::new();
    for failure in [
        status(401),
        status(429),
        status(500),
        Err(MarketError::Unreachable),
        ok("not json"),
    ] {
        let mut h = world().unlinked().build();
        h.net.script("POST /v1/auth/signin", failure);
        transcript += &format!(
            "{:?}",
            h.run(MarketIntent::SignIn {
                email: Secret::new(email),
                password: Secret::new(password),
            })
        );
        h.net.script("GET /v2/me", status(401));
        transcript += &format!(
            "{:?}",
            h.run(MarketIntent::LinkToken {
                token: Secret::new(token)
            })
        );
        let mut linked = world().build();
        linked.net.script("GET /v2/items", status(500));
        transcript += &format!("{:?}", linked.refresh());
        transcript += &format!("{:?}", linked.runtime.snapshot().slices);
        transcript += &format!("{:?}", h.runtime.snapshot().slices);
    }
    for secret in [
        email,
        password,
        token,
        "fake-token",
        "api.warframe.market",
        "https://",
    ] {
        assert!(
            !transcript.contains(secret),
            "{secret} leaked: {transcript}"
        );
    }
    assert!(!logged().contains(token));
}

#[test]
fn a_missing_signin_route_points_at_the_paste_path() {
    let message = failure_message(MarketError::SigninUnavailable);
    assert!(message.contains("token"), "unhelpful message: {message}");

    let mut h = world().unlinked().build();
    h.net.script("POST /v1/auth/signin", status(404));
    let outcome = h.run(MarketIntent::SignIn {
        email: Secret::new("player@example.invalid"),
        password: Secret::new("pw"),
    });
    assert_eq!(outcome, market_error(MarketError::SigninUnavailable));
}

#[test]
fn signing_in_verifies_stores_the_token_and_reads_the_account() {
    let mut h = world().unlinked().build();
    h.net.script(
        "POST /v1/auth/signin",
        ok_with("{}", "JWT signed-in-fake-token"),
    );
    h.script_account(&[sell("000000000000000000000001", BRATON_ID, 1)]);

    assert_eq!(h.run(sign_in_intent()), Outcome::Done);

    assert_eq!(h.keyring.token().as_deref(), Some("signed-in-fake-token"));
    let market = h.market();
    assert_eq!(market.link, LinkState::Linked);
    assert_eq!(market.backing, Some(SecretBacking::Keyring));
    assert_eq!(market.orders.len(), 1);
    assert!(market.fetched_at.is_some());
    let body = &h.net.bodies("POST /v1/auth/signin")[0];
    assert!(body.contains("\"auth_type\":\"header\""));
    assert_eq!(
        h.net.tokens("GET /v2/orders/my"),
        vec![Some("signed-in-fake-token".to_owned())]
    );
}

#[test]
fn a_refused_sign_in_stores_nothing_and_changes_nothing() {
    let mut h = world().unlinked().build();
    h.net.script("POST /v1/auth/signin", status(401));

    assert_eq!(h.run(sign_in_intent()), market_error(MarketError::Rejected));

    assert_eq!(h.keyring.token(), None);
    assert_eq!(h.market().link, LinkState::Unlinked);
    assert_eq!(h.net.total(), 1, "no read follows a refused sign-in");
}

#[test]
fn a_blank_sign_in_is_refused_without_a_request() {
    let mut h = world().unlinked().build();
    let outcome = h.run(MarketIntent::SignIn {
        email: Secret::new("  "),
        password: Secret::new("pw"),
    });
    assert_eq!(outcome, market_error(MarketError::Rejected));
    assert_eq!(h.net.total(), 0);
}

#[test]
fn a_pasted_token_is_verified_before_it_is_kept() {
    let mut h = world().unlinked().build();
    h.net.script("GET /v2/me", status(401));
    let outcome = h.run(MarketIntent::LinkToken {
        token: Secret::new("bad-paste"),
    });
    assert_eq!(outcome, market_error(MarketError::Unauthorized));
    assert_eq!(
        h.keyring.token(),
        None,
        "a bad paste fails at the paste box"
    );
    assert_eq!(h.market().link, LinkState::Unlinked);

    h.net
        .script("GET /v2/me", ok_with("{}", "Bearer renewed-paste"));
    h.script_account(&[]);
    let outcome = h.run(MarketIntent::LinkToken {
        token: Secret::new("good-paste"),
    });
    assert_eq!(outcome, Outcome::Done);
    assert_eq!(h.keyring.token().as_deref(), Some("renewed-paste"));
    assert_eq!(h.market().link, LinkState::Linked);
}

#[test]
fn signing_out_clears_the_token_and_the_orders() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    assert_eq!(h.orders().len(), 1);

    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);

    assert_eq!(h.keyring.token(), None);
    let market = h.market();
    assert_eq!(market.link, LinkState::Unlinked);
    assert!(market.orders.is_empty());
    assert!(market.listable.is_empty());
    assert_eq!(market.fetched_at, None);
    assert_eq!(h.market_health().last_success, None);
    // The item table went with the account, and an unlinked session asks for nothing.
    let before = h.net.total();
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.net.total(), before);
}

#[test]
fn signing_in_while_sign_out_is_clearing_keeps_the_new_credential() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    let (clear_entered, release_clear) = h.keyring.hold_next_clear();

    let sign_out = h.runtime.dispatch(MarketIntent::SignOut);
    clear_entered.recv_timeout(WAIT).expect("clear entered");

    h.net.script(
        "POST /v1/auth/signin",
        ok_with("{}", "JWT signed-in-after-signout"),
    );
    h.script_account(&[sell("000000000000000000000006", BRATON_ID, 1)]);
    let sign_in = h.runtime.dispatch(sign_in_intent());
    h.net.wait_for("POST /v1/auth/signin", 1);

    release_clear.send(()).unwrap();
    assert_eq!(h.probe.finish(sign_out), Outcome::Done);
    assert_eq!(h.probe.finish(sign_in), Outcome::Done);

    assert_eq!(
        h.keyring.token().as_deref(),
        Some("signed-in-after-signout")
    );
    assert_eq!(h.market().link, LinkState::Linked);
    let orders = h.orders();
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].order_id, "000000000000000000000006");
}

#[test]
fn reads_while_sign_out_is_clearing_do_not_relink() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    let requests_before = h.net.total();
    let (clear_entered, release_clear) = h.keyring.hold_next_clear();

    let sign_out = h.runtime.dispatch(MarketIntent::SignOut);
    clear_entered.recv_timeout(WAIT).expect("clear entered");

    assert_eq!(h.run(MarketIntent::RefreshOrders), Outcome::Done);
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(h.net.total(), requests_before);
    assert_eq!(h.market().link, LinkState::Unlinked);

    release_clear.send(()).unwrap();
    assert_eq!(h.probe.finish(sign_out), Outcome::Done);

    assert_eq!(h.keyring.token(), None);
    assert_eq!(h.market().link, LinkState::Unlinked);
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.net.total(), requests_before);
}

#[test]
fn sign_in_refresh_panic_retains_the_new_link_for_retry() {
    let mut h = world().unlinked().build();
    h.net
        .script("POST /v1/auth/signin", ok_with("{}", "JWT new-token"));
    h.net.script_panic("GET /v2/items");

    assert_eq!(
        h.run(sign_in_intent()),
        Outcome::Failed(IntentError::WorkerPanicked)
    );
    assert_eq!(h.keyring.token().as_deref(), Some("new-token"));
    assert_eq!(h.market().link, LinkState::Linked);
    assert_eq!(h.market_health().state, HealthState::Failed);
    h.load(&[]);
    assert_eq!(h.market().link, LinkState::Linked);
}

#[test]
fn a_failing_keyring_falls_back_to_the_session_and_says_so() {
    let mut h = world().unlinked().build();
    h.keyring.fail.store(true, Ordering::SeqCst);
    h.net.script(
        "POST /v1/auth/signin",
        ok_with("{}", "JWT session-only-token"),
    );
    h.script_account(&[sell("000000000000000000000001", BRATON_ID, 1)]);

    assert_eq!(h.run(sign_in_intent()), Outcome::Done);

    let market = h.market();
    assert_eq!(market.link, LinkState::Linked);
    assert_eq!(market.backing, Some(SecretBacking::Session));
    assert_eq!(market.backing_note.as_deref(), Some("keyring locked"));
    assert_eq!(h.keyring.token(), None, "nothing reached the failing store");
    // The session copy serves the next read.
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(
        h.net.tokens("GET /v2/orders/my").last().unwrap().as_deref(),
        Some("session-only-token")
    );
}

#[test]
fn a_session_token_is_forgotten_on_sign_out() {
    let mut h = world().unlinked().build();
    h.keyring.fail.store(true, Ordering::SeqCst);
    h.net.script(
        "POST /v1/auth/signin",
        ok_with("{}", "JWT session-only-token"),
    );
    h.script_account(&[]);
    assert_eq!(h.run(sign_in_intent()), Outcome::Done);

    assert_eq!(
        h.run(MarketIntent::SignOut),
        market_error(MarketError::CredentialUnavailable)
    );

    let before = h.net.total();
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.net.total(), before, "no token survives the session store");
    assert_eq!(h.market().link, LinkState::Unlinked);
}

#[test]
fn failed_keyring_clear_stays_signed_out_and_can_be_retried() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    h.keyring.fail.store(true, Ordering::SeqCst);
    assert_eq!(
        h.run(MarketIntent::SignOut),
        market_error(MarketError::CredentialUnavailable)
    );
    assert!(h.market().clear_failed);
    assert!(h.keyring.token().is_some());
    h.keyring.fail.store(false, Ordering::SeqCst);
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.market().link, LinkState::Unlinked);
    assert_eq!(h.net.total(), 0);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    assert!(!h.market().clear_failed);
    assert!(h.keyring.token().is_none());
}

#[test]
fn fallback_does_not_hide_an_uncleared_persistent_token() {
    let mut h = world().build();
    h.keyring.fail.store(true, Ordering::SeqCst);
    assert_eq!(
        h.run(MarketIntent::RefreshStatus),
        market_error(MarketError::CredentialUnavailable)
    );
    assert_eq!(h.market().backing, Some(SecretBacking::Keyring));
    assert_eq!(
        h.run(MarketIntent::SignOut),
        market_error(MarketError::CredentialUnavailable)
    );
    assert!(h.market().clear_failed);
    h.keyring.fail.store(false, Ordering::SeqCst);
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(h.market().link, LinkState::Unlinked);
    assert!(h.keyring.token().is_some());
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    assert!(h.keyring.token().is_none());
}

#[test]
fn token_never_reaches_the_log() {
    capture_logs();
    let secret = "a1b2c3d4-fake-market-token-0001";
    let mut h = world().unlinked().build();
    h.net.script(
        "POST /v1/auth/signin",
        ok_with("{}", &format!("JWT {secret}")),
    );
    h.script_account(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    assert_eq!(h.run(sign_in_intent()), Outcome::Done);
    assert_eq!(h.keyring.token().as_deref(), Some(secret));
    h.net.script(
        "DELETE /v2/order/000000000000000000000001",
        Ok(MarketResponse {
            status: 403,
            authorization: Some("private-response-token".to_owned().into()),
            body: b"private-response-body".to_vec(),
        }),
    );
    assert_eq!(
        h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into(),
        }),
        market_error(MarketError::Forbidden)
    );
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    // A refused credential logs too.
    h.net.script("GET /v2/me", status(401));
    let _ = h.run(MarketIntent::LinkToken {
        token: Secret::new(secret),
    });

    let log = logged();
    assert!(
        log.contains("market: sign in ok"),
        "nothing was logged: {log}"
    );
    assert!(
        !log.contains(secret),
        "the market token must never appear in the log channel"
    );
    assert!(
        log.contains(r#"operation="delete""#),
        "missing operation: {log}"
    );
    assert!(log.contains("status=403"), "missing HTTP status: {log}");
    for forbidden in [
        "player@example.invalid",
        "fake-password",
        "private-response-token",
        "private-response-body",
        "000000000000000000000001",
        "https://",
        "Bearer",
        "JWT",
    ] {
        assert!(!log.contains(forbidden), "{forbidden} reached the log");
    }
    let debug = format!("{:?}", h.runtime.snapshot().slices);
    assert!(!debug.contains(secret));
}

#[test]
fn a_write_after_a_refused_credential_asks_for_a_relink() {
    let mut h = world().build();
    h.net.script("GET /v2/items", ok(ITEMS));
    h.net.script("GET /v2/orders/my", status(401));
    assert_eq!(h.refresh(), Outcome::Done);

    let outcome = h.run(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000010".into(),
    });

    assert_eq!(outcome, market_error(MarketError::Unauthorized));
    assert!(!h.net.wrote());
}

#[test]
fn a_refused_write_keeps_the_account_linked() {
    for code in [401, 403] {
        let mut h = overselling();
        let before = h.orders();
        let fetched_at = h.market().fetched_at;
        let credential = h.keyring.token();
        h.net
            .script("DELETE /v2/order/000000000000000000000001", status(code));

        let outcome = h.run(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into(),
        });

        assert_eq!(outcome, market_error(MarketError::Forbidden));
        assert_eq!(h.market().link, LinkState::Linked);
        assert_eq!(h.orders(), before);
        assert_eq!(h.market().fetched_at, fetched_at);
        assert_eq!(h.keyring.token(), credential);
    }
}

#[test]
fn reserved_credentials_are_not_used_before_the_core_applies_the_store() {
    let mut h = overselling();
    let (entered, release_store) = h.keyring.hold_next_store();
    let release_refresh = h.net.script_held(
        "GET /v2/orders/my",
        ok(&orders_json(&[sell(
            "000000000000000000000007",
            BRATON_ID,
            1,
        )])),
    );
    h.net
        .script("POST /v1/auth/signin", ok_with("{}", "JWT other-account"));
    let sign_in = h.runtime.dispatch(sign_in_intent());
    entered.recv_timeout(WAIT).expect("store entered");
    let status = h.runtime.dispatch(MarketIntent::RefreshStatus);
    let read = h.runtime.dispatch(MarketIntent::RefreshOrders);
    let write = h.runtime.dispatch(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });
    let presence = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    h.runtime.flush().unwrap();
    assert_eq!(h.net.count("DELETE /v2/order/000000000000000000000001"), 0);
    assert_eq!(h.presence.connects(), 0);
    release_store.send(()).unwrap();
    h.net.wait_for("GET /v2/orders/my", 2);
    for intent in [status, read, write, presence] {
        assert_eq!(
            h.probe.finish(intent),
            Outcome::Failed(IntentError::Cancelled)
        );
    }
    assert_eq!(h.net.count("GET /v2/orders/my"), 2);
    assert_eq!(h.net.count("DELETE /v2/order/000000000000000000000001"), 0);
    assert_eq!(h.presence.connects(), 0);
    release_refresh.send(()).unwrap();
    assert_eq!(h.probe.finish(sign_in), Outcome::Done);
    assert_eq!(h.orders()[0].order_id, "000000000000000000000007");
}

#[test]
fn a_connect_overtaken_by_a_sign_out_is_dropped() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    let id = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);

    // The connect either finished first (and was closed by the sign-out) or lost the race and was
    // dropped on arrival; in both cases no connection survives.
    let outcome = h.probe.finish(id);
    assert!(matches!(
        outcome,
        Outcome::Done | Outcome::Failed(IntentError::Cancelled)
    ));
    wait_until("every connection to close", || {
        (0..h.presence.connects()).all(|i| h.presence.closed(i).load(Ordering::SeqCst))
    });
    assert_eq!(
        h.market().presence,
        runtime::market::PresenceView::default()
    );
}

#[test]
fn market_intents_never_print_a_credential() {
    let printed = format!(
        "{:?}",
        [
            MarketIntent::SignIn {
                email: Secret::new("player@example.invalid"),
                password: Secret::new("hunter2"),
            },
            MarketIntent::LinkToken {
                token: Secret::new("fake-token-value"),
            },
        ]
    );
    for secret in ["player@example.invalid", "hunter2", "fake-token-value"] {
        assert!(!printed.contains(secret), "{printed}");
    }
}

#[test]
fn stale_set_panic_does_not_pause_replaced_catalogue() {
    use runtime::selling::{SellingIntent, SetEvidence};
    let mut h = selling_set_world();
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    let release = h.net.script_held_panic("GET /v2/item/a_prime_set/set");
    assert_eq!(h.run(SellingIntent::EnsureListings), Outcome::Done);
    assert_eq!(h.run(CollectionIntent::RefreshInventory), Outcome::Done);
    h.net.wait_for("GET /v2/item/a_prime_set/set", 1);
    h.net.script("GET /v2/items", ok(SELLING_SET_ITEMS));
    h.net
        .script("GET /v2/item/a_prime_set/set", ok(SELLING_SET_A));
    h.net
        .script("GET /v2/item/b_prime_set/set", ok(SELLING_SET_B));
    assert_eq!(h.run(SellingIntent::RefreshListings), Outcome::Done);
    let health = h.market_health();
    release.send(()).unwrap();
    wait_until("replacement set details", || {
        h.runtime
            .snapshot()
            .slices
            .selling
            .rows
            .iter()
            .any(|row| row.listing_id == "sb" && row.set == SetEvidence::Complete(2))
    });
    assert!(
        !h.runtime
            .snapshot()
            .slices
            .selling
            .set_progress
            .as_ref()
            .unwrap()
            .paused
    );
    assert_eq!(h.market_health(), health);
}

#[test]
fn a_stale_write_releases_its_own_guard_when_credential_replacement_fails() {
    for panics in [false, true] {
        let mut h = world()
            .rows(vec![held(BRATON_PATH, 2, None)])
            .build_with_direct_store(true);
        h.load(&[sell("000000000000000000000001", BRATON_ID, 5)]);
        let release = if panics {
            h.net
                .script_held_panic("DELETE /v2/order/000000000000000000000001")
        } else {
            h.net
                .script_held("DELETE /v2/order/000000000000000000000001", ok("{}"))
        };
        let old = h.runtime.dispatch(MarketIntent::RemoveOrder {
            order_id: "000000000000000000000001".into(),
        });
        h.net
            .wait_for("DELETE /v2/order/000000000000000000000001", 1);
        h.net.script(
            "POST /v1/auth/signin",
            ok_with("{}", "JWT rejected-by-keyring"),
        );
        h.keyring.fail.store(true, Ordering::SeqCst);
        assert_eq!(
            h.run(sign_in_intent()),
            market_error(MarketError::CredentialUnavailable)
        );
        h.keyring.fail.store(false, Ordering::SeqCst);
        // A stale credential must not admit the follow-up refresh.
        release.send(()).unwrap();
        assert_eq!(
            h.probe.finish(old),
            if panics {
                Outcome::Failed(IntentError::Cancelled)
            } else {
                Outcome::Done
            }
        );

        assert_eq!(h.market().link, LinkState::NeedsRelink);
        assert_eq!(
            h.run(MarketIntent::RemoveOrder {
                order_id: "000000000000000000000001".into()
            }),
            market_error(MarketError::Unauthorized)
        );
        h.net
            .script("POST /v1/auth/signin", ok_with("{}", "JWT confirmed"));
        h.script_account(&[sell("000000000000000000000001", BRATON_ID, 5)]);
        assert_eq!(h.run(sign_in_intent()), Outcome::Done);
        write_ok(&h, "DELETE /v2/order/000000000000000000000001");
        assert_eq!(
            h.run(MarketIntent::RemoveOrder {
                order_id: "000000000000000000000001".into(),
            }),
            Outcome::Done
        );
    }
}

#[test]
fn a_panicking_sign_out_can_be_retried() {
    let mut h = world().build();
    h.keyring.panic_clear.store(true, Ordering::SeqCst);
    assert_eq!(
        h.run(MarketIntent::SignOut),
        Outcome::Failed(IntentError::WorkerPanicked)
    );
    assert!(h.market().clear_failed);
    assert_eq!(h.market_health().state, HealthState::Failed);
    h.keyring.panic_clear.store(false, Ordering::SeqCst);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    assert!(!h.market().clear_failed);
}

#[test]
fn sign_out_before_mutation_admission_prevents_the_old_account_send() {
    let mut h = overselling();
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    *lock(&h.net.admission_gate) = Some((entered, blocked));
    let write = h.runtime.dispatch(MarketIntent::RemoveOrder {
        order_id: "000000000000000000000001".into(),
    });
    waiting.recv_timeout(WAIT).unwrap();
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    release.send(()).unwrap();
    assert_eq!(
        h.probe.finish(write),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert_eq!(h.net.count("DELETE /v2/order/000000000000000000000001"), 0);
}

#[test]
fn disappearing_credential_retires_inflight_restored_identity_refresh() {
    for disappearance_read in [false, true] {
        let mut h = world().managed().recover_identity().build();
        assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
        let release = h.net.script_held(
            "GET /v2/me",
            ok_with(r#"{"data":{"id":"fixture"}}"#, "JWT renewed"),
        );
        let refresh = h.runtime.dispatch(MarketIntent::RefreshOrders);
        h.net.wait_for("GET /v2/me", 1);
        *lock(&h.keyring.held) = None;
        let loss = if disappearance_read {
            MarketIntent::RefreshOrders
        } else {
            MarketIntent::RefreshStatus
        };
        assert_eq!(h.run(loss), Outcome::Done);
        release.send(()).unwrap();
        assert_eq!(
            h.probe.finish(refresh),
            Outcome::Failed(IntentError::Cancelled)
        );
        assert!(lock(&h.keyring.held).is_none());
        assert_eq!(h.market().link, LinkState::Unlinked);
    }
}

#[test]
fn transient_keyring_read_failure_keeps_link_and_can_be_retried() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    let before = h.orders();
    let token = h.keyring.token();
    h.keyring.fail.store(true, Ordering::SeqCst);
    assert_eq!(
        h.refresh(),
        market_error(MarketError::CredentialUnavailable)
    );
    assert_eq!(h.market().link, LinkState::Linked);
    assert_eq!(h.orders(), before);
    assert_eq!(h.keyring.token(), token);
    h.keyring.fail.store(false, Ordering::SeqCst);
    h.net.script("GET /v2/orders/my", ok(&orders_json(&[])));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.net.tokens("GET /v2/orders/my").last().unwrap(), &token);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    assert_eq!(h.keyring.token(), None);
}
