use super::*;
use std::time::Duration;

#[test]
fn a_stale_panicking_presence_connection_cannot_replace_signed_out_health() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    *lock(&h.presence.connect_gate) = Some((entered, blocked));
    h.presence.panic_connect.store(true, Ordering::SeqCst);
    let connect = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    waiting
        .recv_timeout(WAIT)
        .expect("presence connector did not start");
    let sign_out = h.runtime.dispatch(MarketIntent::SignOut);
    release.send(()).unwrap();
    assert_eq!(h.probe.finish(sign_out), Outcome::Done);
    let signed_out_health = h.market_health();
    assert_eq!(
        h.probe.finish(connect),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert_eq!(h.market().link, LinkState::Unlinked);
    assert_eq!(h.market_health(), signed_out_health);
}

#[test]
fn a_presence_connection_for_a_reserved_old_account_is_closed() {
    let mut h = world().build();
    h.load(&[]);
    let (entered, waiting) = mpsc::channel();
    let (release_connect, blocked) = mpsc::channel();
    *lock(&h.presence.connect_gate) = Some((entered, blocked));
    let connect = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    waiting.recv_timeout(WAIT).unwrap();
    h.net
        .script("POST /v1/auth/signin", ok_with("{}", "JWT replacement"));
    let release_refresh = h
        .net
        .script_held("GET /v2/orders/my", ok(&orders_json(&[])));
    let sign_in = h.runtime.dispatch(sign_in_intent());
    h.net.wait_for("GET /v2/orders/my", 2);
    release_connect.send(()).unwrap();
    assert_eq!(
        h.probe.finish(connect),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert!(h.presence.closed(0).load(Ordering::SeqCst));
    assert_eq!(
        h.market().presence,
        runtime::market::PresenceView::default()
    );
    release_refresh.send(()).unwrap();
    assert_eq!(h.probe.finish(sign_in), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false
        }),
        Outcome::Done
    );
    assert!(!h.presence.closed(1).load(Ordering::SeqCst));
}

#[test]
fn a_stale_panicking_watcher_closes_only_its_owned_socket() {
    let mut h = world().build();
    h.load(&[]);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false,
        }),
        Outcome::Done
    );
    let old_link = h.presence.link(0);
    h.net
        .script("POST /v1/auth/signin", ok_with("{}", "JWT replacement"));
    let release_refresh = h
        .net
        .script_held("GET /v2/orders/my", ok(&orders_json(&[])));
    let sign_in = h.runtime.dispatch(sign_in_intent());
    h.net.wait_for("GET /v2/orders/my", 2);
    let old_health = h.market_health();
    old_link.panic_committed.store(true, Ordering::SeqCst);
    wait_until("stale watcher socket to close", || {
        old_link.closed.load(Ordering::SeqCst)
    });
    h.runtime.flush().unwrap();
    assert_eq!(h.market_health(), old_health);
    assert_eq!(
        h.market().presence,
        runtime::market::PresenceView::default()
    );
    release_refresh.send(()).unwrap();
    assert_eq!(h.probe.finish(sign_in), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false,
        }),
        Outcome::Done
    );
    assert!(!h.presence.closed(1).load(Ordering::SeqCst));
}

#[test]
fn a_panicking_presence_watcher_closes_the_current_connection() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false,
        }),
        Outcome::Done
    );
    let link = h.presence.link(0);
    link.panic_committed.store(true, Ordering::SeqCst);
    wait_until("watcher failure", || {
        h.market_health().state == HealthState::Failed
    });
    wait_until("watcher socket to close", || {
        link.closed.load(Ordering::SeqCst)
    });
    assert_eq!(
        h.market().presence,
        runtime::market::PresenceView::default()
    );
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false,
        }),
        Outcome::Done
    );
}

#[test]
fn presence_needs_a_linked_account() {
    let mut h = world().unlinked().build();
    let outcome = h.run(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    assert_eq!(outcome, refused(NOT_LINKED));
    assert_eq!(h.presence.connects(), 0);
}

#[test]
fn a_presence_request_connects_with_the_stored_token_and_reports_what_the_server_committed() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);

    let outcome = h.run(MarketIntent::SetPresence {
        status: Some(Presence::Ingame),
        auto: false,
    });

    assert_eq!(outcome, Outcome::Done);
    assert_eq!(
        lock(&h.presence.tokens).clone(),
        vec!["fake-token".to_owned()]
    );
    let view = h.market().presence;
    assert_eq!(view.wanted, Some(Presence::Ingame));
    assert_eq!(
        view.status, None,
        "nothing is confirmed until the server says so"
    );
    assert!(!view.auto);

    h.presence.link(0).commit(Presence::Ingame);
    wait_until("the committed status", || {
        h.market().presence.status == Some(Presence::Ingame)
    });
}

#[test]
fn switching_status_reuses_the_connection() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false,
        }),
        Outcome::Done
    );
    h.presence.link(0).commit(Presence::Online);
    wait_until("online confirmed", || {
        h.market().presence.status == Some(Presence::Online)
    });
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Invisible),
            auto: false,
        }),
        Outcome::Done
    );

    assert_eq!(h.presence.connects(), 1);
    assert_eq!(
        h.presence.link(0).asked(),
        vec![Presence::Online, Presence::Invisible]
    );
    assert_eq!(h.market().presence.wanted, Some(Presence::Invisible));
    h.presence.link(0).commit(Presence::Online);
    wait_until("the server's answer", || {
        h.market().presence.status == Some(Presence::Online)
    });
    assert_eq!(h.market().presence.wanted, Some(Presence::Invisible));
}

#[test]
fn offline_reversal_retires_unconfirmed_online_and_waits_for_new_confirmation() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Invisible),
            auto: false,
        }),
        Outcome::Done
    );
    let old = h.presence.link(0);
    old.commit(Presence::Invisible);
    wait_until("invisible confirmed", || {
        h.market().presence.status == Some(Presence::Invisible)
    });
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false,
        }),
        Outcome::Done
    );
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Invisible),
            auto: false
        }),
        Outcome::Done
    );
    assert!(h.presence.closed(0).load(Ordering::SeqCst));
    assert_eq!(h.presence.connects(), 2);
    assert_eq!(h.presence.link(1).asked(), vec![Presence::Invisible]);
    assert_eq!(h.market().presence.status, None);
    old.commit(Presence::Online);
    assert_eq!(h.market().presence.status, None);
    h.presence.link(1).commit(Presence::Invisible);
    wait_until("new invisible confirmation", || {
        h.market().presence.status == Some(Presence::Invisible)
    });
}

#[test]
fn going_offline_closes_the_connection() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    h.run(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    let closed = h.presence.closed(0);
    h.presence.link(0).commit(Presence::Online);
    wait_until("the committed status", || {
        h.market().presence.status == Some(Presence::Online)
    });

    let outcome = h.run(MarketIntent::SetPresence {
        status: None,
        auto: false,
    });

    assert_eq!(outcome, Outcome::Done);
    wait_until("the connection to close", || closed.load(Ordering::SeqCst));
    assert_eq!(
        h.market().presence,
        runtime::market::PresenceView::default()
    );
}

#[test]
fn signing_out_closes_the_presence_connection() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    h.run(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: true,
    });
    let closed = h.presence.closed(0);

    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);

    wait_until("the connection to close", || closed.load(Ordering::SeqCst));
    assert_eq!(
        h.market().presence,
        runtime::market::PresenceView::default()
    );
}

#[test]
fn signing_out_closes_presence_before_completing_even_with_a_watcher_handle() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false
        }),
        Outcome::Done
    );
    let held_handle = h.presence.link(0);
    let closed = h.presence.closed(0);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    assert!(closed.load(Ordering::SeqCst));
    drop(held_handle);
}

#[test]
fn rejected_account_closes_presence_before_reporting_relink() {
    let mut h = world().build();
    h.load(&[sell("000000000000000000000001", BRATON_ID, 1)]);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false
        }),
        Outcome::Done
    );
    let held_handle = h.presence.link(0);
    let closed = h.presence.closed(0);
    h.net.script("GET /v2/orders/my", status(401));
    assert_eq!(h.refresh(), Outcome::Done);
    assert_eq!(h.market().link, LinkState::NeedsRelink);
    assert!(closed.load(Ordering::SeqCst));
    drop(held_handle);
}

#[test]
fn shutdown_stops_the_presence_worker_and_closes_the_connection() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    h.run(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    let closed = h.presence.closed(0);

    h.runtime.shutdown();

    assert!(
        closed.load(Ordering::SeqCst),
        "shutdown joined the core, which drops the connection"
    );
}

#[test]
fn an_automatic_presence_follows_the_game() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    h.run(MarketIntent::SetPresence {
        status: None,
        auto: true,
    });
    assert_eq!(h.market().presence.wanted, Some(Presence::Online));
    assert!(h.market().presence.auto);

    h.observe(Observation::GameProcess { running: true });
    wait_until("the status to follow the game", || {
        h.market().presence.wanted == Some(Presence::Ingame)
    });
    assert_eq!(
        h.presence.link(0).asked(),
        vec![Presence::Online, Presence::Ingame]
    );

    h.observe(Observation::GameProcess { running: false });
    wait_until("the status to follow the game closing", || {
        h.market().presence.wanted == Some(Presence::Online)
    });
}

#[test]
fn automatic_presence_applies_game_changes_during_connection() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    let (entered, connecting) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    *lock(&h.presence.connect_gate) = Some((entered, release));

    let id = h.runtime.dispatch(MarketIntent::SetPresence {
        status: None,
        auto: true,
    });
    connecting.recv_timeout(WAIT).unwrap();
    h.observe(Observation::GameProcess { running: true });
    wait_until("presence to follow the game during connect", || {
        h.market().presence.wanted == Some(Presence::Ingame)
    });
    resume.send(()).unwrap();
    assert_eq!(h.probe.finish(id), Outcome::Done);
    assert_eq!(
        h.presence.link(0).asked(),
        vec![Presence::Online, Presence::Ingame]
    );
}

#[test]
fn a_connection_without_a_token_leaves_presence_off() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    h.keyring.fail.store(true, Ordering::SeqCst);

    let outcome = h.run(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });

    // An unavailable keyring is retryable, and must not look like a missing credential.
    assert_eq!(outcome, market_error(MarketError::CredentialUnavailable));
    assert_eq!(h.presence.connects(), 0);
    assert_eq!(h.market().presence.wanted, None);
}

#[test]
fn blocked_presence_close_does_not_block_core_or_finish_signout() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false
        }),
        Outcome::Done
    );
    let link = h.presence.link(0);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    *lock(&link.close_gate) = Some((entered, blocked));
    let signout = h.runtime.dispatch(MarketIntent::SignOut);
    waiting.recv_timeout(WAIT).unwrap();
    assert_eq!(h.run(AccessIntent::SetMasteryMarks(false)), Outcome::Done);
    assert!(
        !h.probe
            .outcomes
            .iter()
            .any(|(id, result)| *id == signout && result.is_final())
    );
    release.send(()).unwrap();
    assert_eq!(h.probe.finish(signout), Outcome::Done);
    assert!(link.closed.load(Ordering::SeqCst));
}

#[test]
fn panicking_presence_close_fails_signout_and_can_be_retried() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false
        }),
        Outcome::Done
    );
    let link = h.presence.link(0);
    link.panic_close.store(true, Ordering::SeqCst);
    assert!(matches!(h.run(MarketIntent::SignOut), Outcome::Failed(_)));
    assert!(!link.closed.load(Ordering::SeqCst));
    link.panic_close.store(false, Ordering::SeqCst);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    assert!(link.closed.load(Ordering::SeqCst));
}

#[test]
fn sign_out_waits_for_a_blocked_presence_connector_without_blocking_the_core() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    *lock(&h.presence.connect_gate) = Some((entered, blocked));
    let connect = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    waiting.recv_timeout(WAIT).unwrap();
    let signout = h.runtime.dispatch(MarketIntent::SignOut);
    assert_eq!(h.run(AccessIntent::SetMasteryMarks(false)), Outcome::Done);
    assert!(
        !h.probe
            .outcomes
            .iter()
            .any(|(id, result)| *id == signout && result.is_final())
    );
    let (close_entered, close_waiting) = mpsc::channel();
    let (release_close, close_blocked) = mpsc::channel();
    *lock(&h.presence.new_close_gate) = Some((close_entered, close_blocked));
    release.send(()).unwrap();
    close_waiting.recv_timeout(WAIT).unwrap();
    assert_eq!(h.run(AccessIntent::SetMasteryMarks(true)), Outcome::Done);
    assert!(
        !h.probe
            .outcomes
            .iter()
            .any(|(id, result)| *id == signout && result.is_final())
    );
    release_close.send(()).unwrap();
    assert_eq!(h.probe.finish(signout), Outcome::Done);
    assert_eq!(
        h.probe.finish(connect),
        Outcome::Failed(IntentError::Cancelled)
    );
    assert!(h.presence.closed(0).load(Ordering::SeqCst));
}

#[test]
fn a_late_stale_connection_close_panic_fails_signout_and_can_be_retried() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    *lock(&h.presence.connect_gate) = Some((entered, blocked));
    h.presence.panic_new_close.store(true, Ordering::SeqCst);
    let connect = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    waiting.recv_timeout(WAIT).unwrap();
    let signout = h.runtime.dispatch(MarketIntent::SignOut);
    h.runtime.flush().unwrap();
    release.send(()).unwrap();
    assert!(matches!(h.probe.finish(signout), Outcome::Failed(_)));
    assert_eq!(
        h.probe.finish(connect),
        Outcome::Failed(IntentError::Cancelled)
    );
    let link = h.presence.link(0);
    assert!(!link.closed.load(Ordering::SeqCst));
    link.panic_close.store(false, Ordering::SeqCst);
    assert_eq!(h.run(MarketIntent::SignOut), Outcome::Done);
    assert!(link.closed.load(Ordering::SeqCst));
}

#[test]
fn shutdown_completes_offline_deferred_by_presence_close() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false
        }),
        Outcome::Done
    );
    let link = h.presence.link(0);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    *lock(&link.close_gate) = Some((entered, blocked));
    let offline = h.runtime.dispatch(MarketIntent::SetPresence {
        status: None,
        auto: false,
    });
    waiting.recv_timeout(WAIT).unwrap();
    assert!(!h.runtime.shutdown_within(Duration::from_millis(30)));
    release.send(()).unwrap();
    h.runtime.shutdown();
    assert_eq!(
        h.probe.finish(offline),
        Outcome::Failed(IntentError::Shutdown)
    );
}

#[test]
fn shutdown_cancels_a_replacement_waiting_for_presence_retirement() {
    let mut h = world().build();
    assert_eq!(h.run(MarketIntent::RefreshStatus), Outcome::Done);
    assert_eq!(
        h.run(MarketIntent::SetPresence {
            status: Some(Presence::Online),
            auto: false
        }),
        Outcome::Done
    );
    let link = h.presence.link(0);
    let (entered, waiting) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    *lock(&link.close_gate) = Some((entered, blocked));
    let offline = h.runtime.dispatch(MarketIntent::SetPresence {
        status: None,
        auto: false,
    });
    waiting.recv_timeout(WAIT).unwrap();
    let replacement = h.runtime.dispatch(MarketIntent::SetPresence {
        status: Some(Presence::Online),
        auto: false,
    });
    h.runtime.flush().unwrap();
    assert_eq!(h.presence.connects(), 1);
    assert!(!h.runtime.shutdown_within(Duration::from_millis(30)));
    release.send(()).unwrap();
    assert!(h.runtime.shutdown_within(WAIT));
    assert_eq!(
        h.probe.finish(offline),
        Outcome::Failed(IntentError::Shutdown)
    );
    assert_eq!(
        h.probe.finish(replacement),
        Outcome::Failed(IntentError::Shutdown)
    );
    assert_eq!(h.presence.connects(), 1);
}

#[test]
fn an_order_write_succeeds_while_an_unrelated_presence_close_blocks_or_fails() {
    for fail_close in [false, true] {
        let mut h = overselling();
        assert_eq!(
            h.run(MarketIntent::SetPresence {
                status: Some(Presence::Online),
                auto: false
            }),
            Outcome::Done
        );
        let link = h.presence.link(0);
        let (entered, waiting) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let offline = if fail_close {
            link.panic_close.store(true, Ordering::SeqCst);
            assert!(matches!(
                h.run(MarketIntent::SetPresence {
                    status: None,
                    auto: false
                }),
                Outcome::Failed(_)
            ));
            None
        } else {
            *lock(&link.close_gate) = Some((entered, blocked));
            let id = h.runtime.dispatch(MarketIntent::SetPresence {
                status: None,
                auto: false,
            });
            waiting.recv_timeout(WAIT).unwrap();
            Some(id)
        };
        write_ok(&h, "DELETE /v2/order/000000000000000000000001");
        assert_eq!(
            h.run(MarketIntent::RemoveOrder {
                order_id: "000000000000000000000001".into()
            }),
            Outcome::Done
        );
        assert_eq!(h.net.count("DELETE /v2/order/000000000000000000000001"), 1);
        if let Some(offline) = offline {
            release.send(()).unwrap();
            assert_eq!(h.probe.finish(offline), Outcome::Done);
        } else {
            link.panic_close.store(false, Ordering::SeqCst);
        }
    }
}
