//! `LayerShellSurface` against the mock compositor: the map sequence, buffers, damage, scale,
//! pacing, unmap and remap, closing and output pinning.

#![cfg(target_os = "linux")]

mod support;

use std::time::{Duration, Instant};

use capture::{BufferSize, LogicalRect};
use overlay::{Damage, OverlaySurface, SurfaceError, SurfaceEvent};
use support::{
    BLUE, Config, Entry, GREEN, OutputSpec, RED, ScaleSend, dp1, dp2, expected_pixels, list,
    map_and_configure, scale, start, wait_events,
};

/// A mock that answers frame callbacks by itself, like a compositor that is always repainting.
fn live() -> Config {
    Config {
        auto_frames: true,
        ..Config::default()
    }
}

fn frame_ready(events: &[SurfaceEvent]) -> bool {
    events.iter().any(|e| matches!(e, SurfaceEvent::FrameReady))
}

/// `DP-1` at scale 1: 160x90.
fn size_1() -> BufferSize {
    BufferSize::new(160, 90)
}

fn is_layer_created(e: &Entry) -> bool {
    matches!(e, Entry::LayerCreated { .. })
}

#[test]
fn map_follows_the_configure_order() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    assert_eq!(config.output, "DP-1");
    assert_eq!(config.logical, LogicalRect::new(0, 0, 160, 90));
    assert_eq!(config.scale, scale(120));
    assert_eq!(surface.config(), Some(&config));

    // Only the bufferless commit so far, and nothing was acked with it.
    let commits = mock.log.commits();
    assert_eq!(commits.len(), 1);
    assert!(commits[0].buffer.is_none() && commits[0].ack.is_none());
    let serial = mock
        .log
        .all()
        .iter()
        .find_map(|e| match e {
            Entry::ConfigureSent { serial, .. } => Some(*serial),
            _ => None,
        })
        .expect("a configure was sent");

    support::present(
        &mut surface,
        &list(size_1(), &[(1.0, 1.0, 10.0, 10.0, RED)]),
        None,
    );
    mock.sync();
    let commits = mock.log.commits();
    assert_eq!(commits.len(), 2);
    assert!(commits[1].buffer.is_some());
    assert_eq!(
        commits[1].ack,
        Some(serial),
        "the ack rides on the first buffer"
    );
    assert!(commits[1].frame_requested);
}

#[test]
fn stalled_active_map_returns_typed_cancellation() {
    use overlay_wayland::LayerShellSurface;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let compositor = start(Config::default());
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let mut surface =
        LayerShellSurface::from_connection_cancellable(compositor.connection(), move || {
            flag.load(Ordering::SeqCst)
        })
        .unwrap();
    compositor.pause();
    let signal = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        cancelled.store(true, Ordering::SeqCst);
    });
    let started = Instant::now();
    assert_eq!(surface.map(&dp1()), Err(SurfaceError::Cancelled));
    signal.join().unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn quiet_compositor_allows_an_idle_wait_longer_than_the_read_budget() {
    let compositor = start(Config::default());
    let mut surface = compositor.surface();
    surface.wait(Duration::ZERO).unwrap();
    let started = Instant::now();
    assert!(surface.wait(Duration::from_millis(2_200)).is_ok());
    assert!(started.elapsed() >= Duration::from_secs(2));
    assert!(surface.wait(Duration::ZERO).is_ok());
}

#[test]
fn too_many_late_outputs_fail_with_a_typed_limit() {
    let config = Config::default();
    let extra = config.outputs[0].clone();
    let compositor = start(config);
    let mut surface = compositor.surface();
    for _ in 0..255 {
        compositor.add_output(extra.clone());
    }
    compositor.sync();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match surface.wait(Duration::from_millis(50)) {
            Err(SurfaceError::RegistryLimit) => break,
            Ok(_) if Instant::now() < deadline => {}
            other => panic!("expected registry limit, got {other:?}"),
        }
    }
}

#[test]
fn idle_cancellation_keeps_the_socket_open_for_unmap() {
    use overlay_wayland::LayerShellSurface;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let compositor = start(Config::default());
    let cancelled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancelled);
    let mut surface =
        LayerShellSurface::from_connection_cancellable(compositor.connection(), move || {
            flag.load(Ordering::SeqCst)
        })
        .unwrap();
    map_and_configure(&mut surface, &dp1());
    surface.wait(Duration::ZERO).unwrap();
    let signal = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        cancelled.store(true, Ordering::SeqCst);
    });
    assert_eq!(
        surface.wait(Duration::from_secs(1)),
        Err(SurfaceError::Cancelled)
    );
    signal.join().unwrap();
    surface.unmap();
    compositor.sync();
    assert_eq!(
        compositor.log.count(|e| matches!(e, Entry::LayerDestroyed)),
        1
    );
    assert_eq!(
        compositor
            .log
            .count(|e| matches!(e, Entry::SurfaceDestroyed)),
        1
    );
}

#[test]
fn the_surface_never_takes_focus_or_input() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    map_and_configure(&mut surface, &dp1());
    let log = mock.log.all();
    let find = |f: fn(&Entry) -> bool| log.iter().any(f);
    assert!(find(|e| matches!(
        e,
        Entry::LayerCreated { output: 0, layer: 3, namespace } if namespace == overlay_wayland::NAMESPACE
    )));
    assert!(
        find(|e| matches!(e, Entry::Anchor(15))),
        "anchored on all four edges"
    );
    assert!(find(|e| matches!(e, Entry::Size(0, 0))));
    assert!(find(|e| matches!(e, Entry::ExclusiveZone(-1))));
    assert!(
        find(|e| matches!(e, Entry::Keyboard(0))),
        "keyboard interactivity none"
    );
    assert!(
        find(|e| matches!(e, Entry::InputRegion { empty: true })),
        "an empty input region: clicks pass through"
    );
}

#[test]
fn fractional_scale_draws_at_the_preferred_density_through_a_viewport() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp2());
    assert_eq!(config.output, "DP-2");
    assert_eq!(config.logical, LogicalRect::new(160, 0, 100, 60));
    assert_eq!(config.scale, scale(192));
    // 100x60 at 1.6.
    assert_eq!(config.buffer_size(), BufferSize::new(160, 96));
    let frame = list(config.buffer_size(), &[(4.0, 4.0, 30.0, 20.0, GREEN)]);
    support::present(&mut surface, &frame, None);
    mock.sync();
    let commit = mock.log.buffer_commits().remove(0);
    let shot = commit.buffer.expect("buffer");
    assert_eq!((shot.width, shot.height), (160, 96));
    assert_eq!(
        commit.viewport,
        Some((100, 60)),
        "the viewport shows it at logical size"
    );
    assert_eq!(commit.buffer_scale, 1);
    assert_eq!(shot.pixels, expected_pixels(&frame));
}

#[test]
fn a_fractional_size_rounds_like_the_contract() {
    // 33x19 logical at 1.6 is 52.8x30.4: 53x30.
    let mock = start(Config::default());
    let mut surface = mock.surface();
    surface.map(&dp2()).expect("map");
    wait_events(&mut surface, |e| !e.is_empty());
    mock.configure(Some((33, 19)));
    let events = wait_events(&mut surface, |e| {
        e.iter()
            .any(|e| matches!(e, SurfaceEvent::Configured(c) if c.logical.width == 33))
    });
    let SurfaceEvent::Configured(config) = events.last().expect("event") else {
        panic!("expected Configured");
    };
    assert_eq!(config.buffer_size(), BufferSize::new(53, 30));
    let frame = list(config.buffer_size(), &[(0.0, 0.0, 5.0, 5.0, RED)]);
    support::present(&mut surface, &frame, None);
    mock.sync();
    let shot = mock.log.buffer_commits().remove(0).buffer.expect("buffer");
    assert_eq!((shot.width, shot.height), (53, 30));
}

#[test]
fn integer_scale_falls_back_to_the_buffer_scale() {
    let mock = start(Config {
        fractional: false,
        ..Config::default()
    });
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp2());
    assert_eq!(config.scale, scale(240), "wl_output.scale 2");
    assert_eq!(config.buffer_size(), BufferSize::new(200, 120));
    let frame = list(config.buffer_size(), &[(4.0, 4.0, 30.0, 20.0, GREEN)]);
    support::present(&mut surface, &frame, None);
    mock.sync();
    let commit = mock.log.buffer_commits().remove(0);
    let shot = commit.buffer.expect("buffer");
    assert_eq!((shot.width, shot.height), (200, 120));
    assert_eq!(commit.buffer_scale, 2);
    assert_eq!(commit.viewport, None);
    assert_eq!(shot.pixels, expected_pixels(&frame));
}

#[test]
fn without_viewporter_the_fractional_scale_is_not_used() {
    let mock = start(Config {
        viewporter: false,
        ..Config::default()
    });
    let mut surface = mock.surface();
    assert!(!surface.capabilities().fractional_scale);
    let config = map_and_configure(&mut surface, &dp2());
    assert_eq!(config.scale, scale(240));
}

#[test]
fn a_late_preferred_scale_reconfigures_and_reallocates() {
    let mock = start(Config {
        scale_send: ScaleSend::Manual,
        auto_frames: true,
        ..Config::default()
    });
    let mut surface = mock.surface();
    // No preferred scale yet: the output's integer scale stands in.
    let first = map_and_configure(&mut surface, &dp2());
    assert_eq!(first.scale, scale(240));
    let a = list(first.buffer_size(), &[(2.0, 2.0, 20.0, 20.0, RED)]);
    support::present(&mut surface, &a, None);
    wait_events(&mut surface, frame_ready);

    mock.preferred_scale(192);
    let events = wait_events(&mut surface, |e| {
        e.iter().any(|e| matches!(e, SurfaceEvent::Configured(_)))
    });
    let SurfaceEvent::Configured(second) = events.last().expect("event") else {
        panic!("expected Configured");
    };
    assert_eq!(second.scale, scale(192));
    assert_eq!(second.buffer_size(), BufferSize::new(160, 96));
    assert_eq!(surface.config(), Some(second));

    // The old size is refused, the new one drawn in full with the viewport.
    assert!(matches!(
        surface.present(&a, Damage::Full),
        Err(SurfaceError::SizeMismatch { .. })
    ));
    let b = list(second.buffer_size(), &[(2.0, 2.0, 20.0, 20.0, BLUE)]);
    surface
        .present(&b, Damage::Rect(capture::BufferRect::new(2, 2, 3, 3)))
        .expect("present");
    mock.sync();
    let commit = mock.log.buffer_commits().pop().expect("commit");
    assert_eq!(
        commit.damage,
        vec![(0, 0, 160, 96)],
        "a new geometry repaints everything"
    );
    assert_eq!(commit.viewport, Some((100, 60)));
    assert_eq!(commit.buffer.expect("buffer").pixels, expected_pixels(&b));
}

#[test]
fn the_scale_sent_with_the_configure_is_known_before_configured() {
    for order in [ScaleSend::BeforeConfigure, ScaleSend::AfterConfigure] {
        let mock = start(Config {
            scale_send: order,
            ..Config::default()
        });
        let mut surface = mock.surface();
        surface.map(&dp2()).expect("map");
        let events = wait_events(&mut surface, |e| !e.is_empty());
        assert_eq!(
            events.len(),
            1,
            "{order:?}: one Configured, with the scale already in it: {events:?}"
        );
        let SurfaceEvent::Configured(config) = &events[0] else {
            panic!("expected Configured");
        };
        assert_eq!(config.scale, scale(192), "{order:?}");
    }
}

#[test]
fn a_resize_configure_reallocates_and_acks_the_newest_serial() {
    let mock = start(live());
    let mut surface = mock.surface();
    let first = map_and_configure(&mut surface, &dp1());
    support::present(
        &mut surface,
        &list(first.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]),
        None,
    );
    wait_events(&mut surface, frame_ready);

    // Two configures before the host draws: the newest one is acked, once.
    mock.configure(Some((100, 50)));
    mock.configure(Some((120, 60)));
    let events = wait_events(&mut surface, |e| {
        e.iter()
            .any(|e| matches!(e, SurfaceEvent::Configured(c) if c.logical.width == 120))
    });
    let SurfaceEvent::Configured(config) = events.last().expect("event") else {
        panic!("expected Configured");
    };
    assert_eq!(config.buffer_size(), BufferSize::new(120, 60));
    let newest = mock
        .log
        .all()
        .iter()
        .rev()
        .find_map(|e| match e {
            Entry::ConfigureSent { serial, .. } => Some(*serial),
            _ => None,
        })
        .expect("serial");
    let frame = list(config.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, BLUE)]);
    support::present(&mut surface, &frame, None);
    mock.sync();
    let commits = mock.log.buffer_commits();
    let last = commits.last().expect("commit");
    assert_eq!(last.ack, Some(newest));
    assert_eq!(
        last.buffer.as_ref().map(|b| (b.width, b.height)),
        Some((120, 60))
    );
    assert_eq!(last.viewport, Some((120, 60)));
    wait_events(&mut surface, frame_ready);
    let again = list(config.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    support::present(&mut surface, &again, Some(&frame));
    mock.sync();
    assert_eq!(mock.log.buffer_commits().last().expect("commit").ack, None);
}

#[test]
fn a_configure_the_host_has_not_heard_of_is_not_acked() {
    let mock = start(live());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    let a = list(config.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    surface.present(&a, Damage::Full).expect("present");
    wait_events(&mut surface, frame_ready);

    // The configure is on the socket, but the surface has not read it: the host still draws the
    // old size and nothing is acked for a size it has not seen.
    mock.configure(Some((120, 60)));
    let b = list(config.buffer_size(), &[(0.0, 0.0, 19.0, 9.0, RED)]);
    surface
        .present(&b, overlay::damage::damage(Some(&a), &b))
        .expect("present at the old size");
    mock.sync();
    let last = mock.log.buffer_commits().pop().expect("commit");
    assert_eq!(last.ack, None);
    assert_eq!(last.buffer.map(|b| (b.width, b.height)), Some((160, 90)));

    let events = wait_events(&mut surface, |e| {
        e.iter()
            .any(|e| matches!(e, SurfaceEvent::Configured(c) if c.logical.width == 120))
    });
    let SurfaceEvent::Configured(new) = events.last().expect("event") else {
        panic!("expected Configured");
    };
    let serial = mock
        .log
        .all()
        .iter()
        .rev()
        .find_map(|e| match e {
            Entry::ConfigureSent { serial, .. } => Some(*serial),
            _ => None,
        })
        .expect("serial");
    surface
        .present(
            &list(new.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]),
            Damage::Full,
        )
        .expect("present at the new size");
    mock.sync();
    assert_eq!(
        mock.log.buffer_commits().pop().expect("commit").ack,
        Some(serial)
    );
}

#[test]
fn buffers_alternate_and_each_shows_the_whole_picture() {
    let mock = start(live());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    let size = config.buffer_size();
    let frames = [
        list(size, &[(10.0, 10.0, 30.0, 20.0, RED)]),
        list(
            size,
            &[
                (10.0, 10.0, 30.0, 20.0, RED),
                (100.0, 60.0, 20.0, 20.0, BLUE),
            ],
        ),
        list(
            size,
            &[
                (10.0, 10.0, 30.0, 20.0, RED),
                (60.0, 30.0, 20.0, 20.0, BLUE),
            ],
        ),
        list(
            size,
            &[
                (14.0, 12.0, 30.0, 20.0, RED),
                (60.0, 30.0, 20.0, 20.0, BLUE),
            ],
        ),
        list(size, &[(14.0, 12.0, 30.0, 20.0, GREEN)]),
        list(
            size,
            &[(14.0, 12.0, 30.0, 20.0, GREEN), (1.0, 1.0, 8.0, 8.0, RED)],
        ),
    ];
    let mut previous: Option<&overlay::DrawList> = None;
    for frame in &frames {
        let damage = overlay::damage::damage(previous, frame);
        surface.present(frame, damage).expect("present");
        wait_events(&mut surface, frame_ready);
        previous = Some(frame);
    }
    mock.sync();
    let commits = mock.log.buffer_commits();
    assert_eq!(commits.len(), frames.len());
    for (n, (commit, frame)) in commits.iter().zip(&frames).enumerate() {
        assert_eq!(
            commit.buffer.as_ref().expect("buffer").pixels,
            expected_pixels(frame),
            "frame {n} shows the whole picture, not just its damage"
        );
    }
    let indices: Vec<_> = commits
        .iter()
        .map(|c| c.buffer_index.expect("index"))
        .collect();
    assert_eq!(indices, [0, 1, 0, 1, 0, 1], "two buffers alternate");
    assert_eq!(surface.buffer_count(), 2);
    assert_eq!(
        mock.log.count(|e| matches!(e, Entry::BufferCreated { .. })),
        2
    );
}

#[test]
fn damage_is_the_repainted_rectangle() {
    let mock = start(live());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    let size = config.buffer_size();
    let a = list(size, &[(10.0, 10.0, 30.0, 20.0, RED)]);
    let b = list(
        size,
        &[
            (10.0, 10.0, 30.0, 20.0, RED),
            (100.0, 60.0, 20.0, 20.0, BLUE),
        ],
    );
    let damage_b = overlay::damage::damage(Some(&a), &b);
    surface.present(&a, Damage::Full).expect("present");
    wait_events(&mut surface, frame_ready);
    surface.present(&b, damage_b).expect("present");
    mock.sync();
    let commits = mock.log.buffer_commits();
    assert_eq!(commits[0].damage, vec![(0, 0, 160, 90)]);
    let Damage::Rect(r) = damage_b else {
        panic!("a rectangle: {damage_b:?}");
    };
    // The renderer grows the rectangle by one pixel for the antialiasing fringe.
    assert_eq!(
        commits[1].damage,
        vec![(
            r.x as i32 - 1,
            r.y as i32 - 1,
            r.width as i32 + 2,
            r.height as i32 + 2
        )]
    );
}

#[test]
fn frame_callbacks_pace_present() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    let a = list(config.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    let b = list(config.buffer_size(), &[(0.0, 0.0, 19.0, 9.0, RED)]);
    surface.present(&a, Damage::Full).expect("present");
    // The compositor has not painted: another present is refused and no event arrives, however
    // long the host waits (no timer).
    assert_eq!(
        surface.present(&b, Damage::Full),
        Err(SurfaceError::NotReady)
    );
    let start_wait = Instant::now();
    assert!(
        surface
            .wait(Duration::from_millis(40))
            .expect("wait")
            .is_empty()
    );
    assert!(start_wait.elapsed() >= Duration::from_millis(35));
    mock.sync();
    assert!(mock.log.commits().last().expect("commit").frame_requested);
    assert_eq!(mock.log.buffer_commits().len(), 1);

    mock.fire_frames();
    wait_events(&mut surface, frame_ready);
    surface
        .present(&b, Damage::Full)
        .expect("present after the callback");
    mock.sync();
    assert_eq!(mock.log.buffer_commits().len(), 2);
}

#[test]
fn watched_visible_commit_ignores_older_callback_after_reconfigure() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    let cfg = map_and_configure(&mut surface, &dp1());
    let old = list(cfg.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    surface.present(&old, Damage::Full).unwrap();
    mock.sync();
    mock.configure(Some((150, 80)));
    let events = wait_events(&mut surface, |e| {
        e.iter()
            .any(|e| matches!(e, SurfaceEvent::Configured(c) if c.logical.width == 150))
    });
    let cfg = events
        .iter()
        .find_map(|e| {
            if let SurfaceEvent::Configured(c) = e {
                Some(c)
            } else {
                None
            }
        })
        .unwrap();
    let visible = list(cfg.buffer_size(), &[(0.0, 0.0, 15.0, 9.0, RED)]);
    surface.present(&visible, Damage::Full).unwrap();
    let commit = surface.commits();
    surface.watch_frame_callback(commit);
    mock.sync();
    assert_eq!(mock.log.buffer_commits().len(), 2);
    assert!(surface.take_watched_frame_callback().is_none());
    mock.fire_one_frame();
    wait_events(&mut surface, frame_ready);
    assert!(surface.take_watched_frame_callback().is_none());
    mock.fire_one_frame();
    wait_events(&mut surface, frame_ready);
    assert!(surface.take_watched_frame_callback().is_some());
}

#[test]
fn an_animation_commits_once_per_callback() {
    let mock = start(live());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    let size = config.buffer_size();
    let mut previous: Option<overlay::DrawList> = None;
    for step in 0..30u32 {
        let frame = list(size, &[(step as f32 * 4.0, 20.0, 20.0, 20.0, RED)]);
        let damage = overlay::damage::damage(previous.as_ref(), &frame);
        surface.present(&frame, damage).expect("present");
        wait_events(&mut surface, frame_ready);
        previous = Some(frame);
    }
    mock.sync();
    let commits = mock.log.commits();
    // The bufferless map commit and one commit per frame; each asked for its callback.
    assert_eq!(commits.len(), 31);
    assert!(
        commits[1..]
            .iter()
            .all(|c| c.frame_requested && c.buffer.is_some())
    );
    assert_eq!(mock.log.count(|e| matches!(e, Entry::FrameDone)), 30);
}

#[test]
fn an_unchanged_picture_is_not_committed_and_keeps_the_turn() {
    let mock = start(live());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    let a = list(config.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    surface.present(&a, Damage::Full).expect("present");
    wait_events(&mut surface, frame_ready);
    surface.present(&a, Damage::None).expect("nothing to draw");
    mock.sync();
    assert_eq!(mock.log.buffer_commits().len(), 1);
    // Still the host's turn: no callback is outstanding for the skipped frame.
    let b = list(config.buffer_size(), &[(0.0, 0.0, 19.0, 9.0, RED)]);
    surface
        .present(&b, a.damage(None))
        .expect("the turn was kept");
    mock.sync();
    assert_eq!(mock.log.buffer_commits().len(), 2);
}

#[test]
fn releases_make_buffers_reusable() {
    let mock = start(Config {
        auto_release: false,
        auto_frames: true,
        ..Config::default()
    });
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    let size = config.buffer_size();
    let frame = |n: u32| list(size, &[(n as f32 * 3.0, 0.0, 10.0, 10.0, RED)]);
    for n in 0..4 {
        surface.present(&frame(n), Damage::Full).expect("present");
        wait_events(&mut surface, frame_ready);
    }
    assert_eq!(surface.buffer_count(), 4);
    let result = surface.present(&frame(4), Damage::Full);
    assert!(
        matches!(&result, Err(SurfaceError::Backend(m)) if m.contains("holds all")),
        "{result:?}"
    );
    mock.release_all();
    // The release events reach the surface through wait; the failed frame did not use its turn.
    surface.wait(Duration::from_millis(30)).expect("wait");
    surface
        .present(&frame(5), Damage::Full)
        .expect("a released buffer is reused");
    mock.sync();
    assert_eq!(surface.buffer_count(), 4);
    assert_eq!(
        mock.log.count(|e| matches!(e, Entry::BufferCreated { .. })),
        4
    );
}

#[test]
fn present_checks_run_closed_unmapped_not_ready_size() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    let frame = list(size_1(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    assert_eq!(
        surface.present(&frame, Damage::Full),
        Err(SurfaceError::NotMapped)
    );
    surface.map(&dp1()).expect("map");
    assert_eq!(
        surface.present(&frame, Damage::Full),
        Err(SurfaceError::NotReady)
    );
    wait_events(&mut surface, |e| !e.is_empty());
    let wrong = list(BufferSize::new(10, 10), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    assert_eq!(
        surface.present(&wrong, Damage::Full),
        Err(SurfaceError::SizeMismatch {
            expected: size_1(),
            got: BufferSize::new(10, 10)
        })
    );
    // A refused frame costs no turn.
    surface.present(&frame, Damage::Full).expect("present");
}

#[test]
fn unmap_destroys_the_surface_and_a_remap_starts_over() {
    let mock = start(live());
    let mut surface = mock.surface();
    let first = map_and_configure(&mut surface, &dp1());
    let frame = list(first.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    surface.present(&frame, Damage::Full).expect("present");
    wait_events(&mut surface, frame_ready);
    assert_eq!(surface.buffer_count(), 1);

    surface.unmap();
    surface.unmap();
    mock.sync();
    assert_eq!(surface.config(), None);
    assert_eq!(surface.buffer_count(), 0);
    assert_eq!(mock.log.count(|e| matches!(e, Entry::LayerDestroyed)), 1);
    assert_eq!(mock.log.count(|e| matches!(e, Entry::SurfaceDestroyed)), 1);
    assert_eq!(
        surface.present(&frame, Damage::Full),
        Err(SurfaceError::NotMapped)
    );
    assert!(
        surface
            .wait(Duration::from_millis(10))
            .expect("wait")
            .is_empty()
    );

    // The remap is the whole sequence again: a bufferless commit, a configure, then the ack
    // with the first buffer, and a full repaint although the host says nothing changed.
    mock.log.clear();
    let second = map_and_configure(&mut surface, &dp1());
    assert_eq!(second, first);
    let commits = mock.log.commits();
    assert_eq!(commits.len(), 1);
    assert!(commits[0].buffer.is_none() && commits[0].ack.is_none());
    let serial = mock
        .log
        .all()
        .iter()
        .find_map(|e| match e {
            Entry::ConfigureSent { serial, .. } => Some(*serial),
            _ => None,
        })
        .expect("configure");
    surface.present(&frame, Damage::Full).expect("present");
    mock.sync();
    let commit = mock.log.buffer_commits().remove(0);
    assert_eq!(commit.ack, Some(serial));
    assert_eq!(commit.damage, vec![(0, 0, 160, 90)]);
    assert_eq!(
        commit.buffer.expect("buffer").pixels,
        expected_pixels(&frame)
    );
    assert_eq!(mock.log.count(is_layer_created), 1);
}

#[test]
fn mapping_again_while_mapped_starts_the_sequence_over() {
    let mock = start(live());
    let mut surface = mock.surface();
    map_and_configure(&mut surface, &dp1());
    let config = map_and_configure(&mut surface, &dp2());
    assert_eq!(config.output, "DP-2");
    assert_eq!(mock.log.count(is_layer_created), 2);
    assert_eq!(mock.log.count(|e| matches!(e, Entry::LayerDestroyed)), 1);
    let frame = list(config.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    surface.present(&frame, Damage::Full).expect("present");
}

#[test]
fn closed_by_the_compositor_is_reported_and_allows_a_remap() {
    let mock = start(live());
    let mut surface = mock.surface();
    let config = map_and_configure(&mut surface, &dp1());
    let frame = list(config.buffer_size(), &[(0.0, 0.0, 9.0, 9.0, RED)]);
    surface.present(&frame, Damage::Full).expect("present");
    wait_events(&mut surface, frame_ready);

    mock.close_layers();
    let events = wait_events(&mut surface, |e| e.contains(&SurfaceEvent::Closed));
    assert!(events.contains(&SurfaceEvent::Closed));
    assert_eq!(surface.config(), None);
    assert_eq!(
        surface.present(&frame, Damage::Full),
        Err(SurfaceError::Closed)
    );
    // `wait` keeps working: it times out instead of failing.
    assert!(
        surface
            .wait(Duration::from_millis(10))
            .expect("wait")
            .is_empty()
    );
    surface.unmap();
    surface.unmap();
    assert_eq!(
        surface.present(&frame, Damage::Full),
        Err(SurfaceError::Closed)
    );

    let again = map_and_configure(&mut surface, &dp1());
    assert_eq!(again, config);
    surface
        .present(&frame, Damage::Full)
        .expect("present after a remap");
    mock.sync();
    // The compositor-closed layer was destroyed once by the client, the new one is alive.
    assert_eq!(mock.log.count(|e| matches!(e, Entry::LayerDestroyed)), 1);
}

#[test]
fn a_closed_layer_ignores_what_was_queued_behind_it() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    surface.map(&dp1()).expect("map");
    wait_events(&mut surface, |e| !e.is_empty());
    mock.configure(None);
    mock.close_layers();
    let events = wait_events(&mut surface, |e| e.contains(&SurfaceEvent::Closed));
    // The configure that raced the close is dropped with it.
    assert!(
        !events
            .iter()
            .skip_while(|e| **e != SurfaceEvent::Closed)
            .any(|e| matches!(e, SurfaceEvent::Configured(_))),
        "{events:?}"
    );
    assert_eq!(surface.config(), None);
}

#[test]
fn the_output_is_pinned_by_name() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    let names: Vec<_> = surface.outputs().into_iter().map(|o| o.name).collect();
    assert_eq!(names, ["DP-1", "DP-2"]);
    map_and_configure(&mut surface, &dp2());
    assert!(
        mock.log
            .all()
            .iter()
            .any(|e| matches!(e, Entry::LayerCreated { output: 1, .. }))
    );
}

#[test]
fn an_unknown_output_fails_clearly_and_creates_nothing() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    let result = surface.map(&support::target("HDMI-A-9", LogicalRect::new(0, 0, 10, 10)));
    let Err(SurfaceError::Backend(message)) = result else {
        panic!("{result:?}");
    };
    assert!(
        message.contains("HDMI-A-9") && message.contains("DP-1") && message.contains("DP-2"),
        "{message}"
    );
    mock.sync();
    assert_eq!(mock.log.count(is_layer_created), 0);
    assert_eq!(surface.config(), None);
    assert!(matches!(
        surface.map(&support::target("", LogicalRect::new(0, 0, 10, 10))),
        Err(SurfaceError::Unsupported(_))
    ));
    // Nothing is mapped, and a good target still works.
    map_and_configure(&mut surface, &dp1());
}

#[test]
fn an_unplugged_output_is_reported_and_a_new_one_can_be_pinned() {
    let mock = start(live());
    let mut surface = mock.surface();
    map_and_configure(&mut surface, &dp2());
    mock.remove_output(1);
    let events = wait_events(&mut surface, |e| e.contains(&SurfaceEvent::OutputGone));
    assert!(events.contains(&SurfaceEvent::OutputGone));
    surface.unmap();
    assert!(
        surface.map(&dp2()).is_err(),
        "the unplugged output is no longer a target"
    );

    mock.add_output(OutputSpec {
        name: "HDMI-A-1",
        position: (0, 90),
        logical: (80, 45),
        wl_scale: 1,
        preferred: Some(120),
    });
    let config = map_and_configure(
        &mut surface,
        &support::target("HDMI-A-1", LogicalRect::new(0, 90, 80, 45)),
    );
    assert_eq!(config.logical, LogicalRect::new(0, 90, 80, 45));
}

#[test]
fn an_output_scale_change_is_reported() {
    let mock = start(Config {
        fractional: false,
        ..live()
    });
    let mut surface = mock.surface();
    let first = map_and_configure(&mut surface, &dp2());
    assert_eq!(first.scale, scale(240));
    mock.set_output_scale(1, 3);
    let events = wait_events(&mut surface, |e| {
        e.iter().any(|e| matches!(e, SurfaceEvent::Configured(_)))
    });
    let SurfaceEvent::Configured(config) = events.last().expect("event") else {
        panic!("expected Configured");
    };
    assert_eq!(config.scale, scale(360));
}

#[test]
fn the_waker_ends_a_wait_from_another_thread_and_is_never_lost() {
    let mock = start(Config::default());
    let mut surface = mock.surface();
    let waker = surface.waker();

    // Before the wait: not lost.
    waker.wake();
    let begin = Instant::now();
    assert!(
        surface
            .wait(Duration::from_secs(5))
            .expect("wait")
            .is_empty()
    );
    assert!(begin.elapsed() < Duration::from_secs(1));
    // Consumed: the next wait blocks again.
    let begin = Instant::now();
    assert!(
        surface
            .wait(Duration::from_millis(30))
            .expect("wait")
            .is_empty()
    );
    assert!(begin.elapsed() >= Duration::from_millis(25));

    // During the wait.
    let waker2 = surface.waker();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        waker2.wake();
    });
    let begin = Instant::now();
    assert!(
        surface
            .wait(Duration::from_secs(5))
            .expect("wait")
            .is_empty()
    );
    assert!(begin.elapsed() < Duration::from_secs(1));
    handle.join().expect("waker thread");
}

#[test]
fn a_compositor_without_layer_shell_is_named() {
    let mock = start(Config {
        layer_shell: false,
        ..Config::default()
    });
    let Err(error) = overlay_wayland::LayerShellSurface::from_connection(mock.connection()) else {
        panic!("a surface without layer-shell");
    };
    assert!(
        matches!(&error, SurfaceError::Unsupported(m) if m.contains("layer-shell")),
        "{error:?}"
    );
}

#[test]
fn map_unmap_stress() {
    let mock = start(Config {
        auto_frames: true,
        snapshots: false,
        ..Config::default()
    });
    let mut surface = mock.surface();
    const CYCLES: usize = 150;
    for cycle in 0..CYCLES {
        let target = if cycle % 3 == 0 { dp2() } else { dp1() };
        let config = map_and_configure(&mut surface, &target);
        let size = config.buffer_size();
        let mut previous: Option<overlay::DrawList> = None;
        for step in 0..3u32 {
            let frame = list(size, &[(step as f32 * 5.0, 3.0, 12.0, 12.0, RED)]);
            let damage = frame.damage(previous.as_ref());
            surface.present(&frame, damage).expect("present");
            wait_events(&mut surface, frame_ready);
            previous = Some(frame);
        }
        // Alternate unmapping right after a configure (no buffer ever attached).
        if cycle % 5 == 4 {
            surface.map(&target).expect("map");
        }
        surface.unmap();
        assert_eq!(surface.buffer_count(), 0);
    }
    mock.sync();
    let created = mock.log.count(is_layer_created);
    assert!(created >= CYCLES);
    assert_eq!(
        mock.log.count(|e| matches!(e, Entry::LayerDestroyed)),
        created
    );
    assert_eq!(
        mock.log.count(|e| matches!(e, Entry::SurfaceDestroyed)),
        created
    );
    // The connection is still healthy after every cycle.
    map_and_configure(&mut surface, &dp1());
}

#[test]
fn large_fractional_buffers_repair_stale_pixels_after_delayed_release() {
    let mut cfg = Config {
        auto_release: false,
        auto_frames: true,
        ..Config::default()
    };
    cfg.outputs[1].logical = (1024, 400);
    let mock = start(cfg);
    let mut surface = mock.surface();
    let target = support::target("DP-2", LogicalRect::new(160, 0, 1024, 400));
    let config = map_and_configure(&mut surface, &target);
    assert_eq!(config.scale, scale(192));
    let size = config.buffer_size();
    assert!(size.width as usize * size.height as usize * 4 > 1024 * 1024);
    let frame = |n: u32| list(size, &[(n as f32 * 25.0, 100.0, 80.0, 100.0, RED)]);
    let mut previous = None;
    for n in 0..4 {
        let next = frame(n);
        let damage = overlay::damage::damage(previous.as_ref(), &next);
        surface.present(&next, damage).expect("present");
        wait_events(&mut surface, frame_ready);
        previous = Some(next);
    }
    mock.release_all();
    surface.wait(Duration::from_millis(30)).expect("release");
    let next = frame(4);
    surface
        .present(&next, overlay::damage::damage(previous.as_ref(), &next))
        .expect("reuse");
    mock.sync();
    let commits = mock.log.buffer_commits();
    assert_eq!(commits.len(), 5);
    for (n, commit) in commits.iter().enumerate() {
        assert_eq!(
            commit.buffer.as_ref().unwrap().pixels,
            expected_pixels(&frame(n as u32))
        );
    }
}
