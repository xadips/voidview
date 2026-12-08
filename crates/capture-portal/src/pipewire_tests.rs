//! Optional end-to-end test: all processes use a fresh, private PipeWire socket and D-Bus.
use std::{
    io::{BufRead, BufReader},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    sync::{Arc, atomic::AtomicBool, mpsc},
    thread,
    time::{Duration, Instant},
};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn private_pipewire_node_identity_and_memfd_frames() {
    if std::env::var_os("VOIDVIEW_TEST_PRIVATE_PIPEWIRE").is_none() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mut bus = Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut address = String::new();
    BufReader::new(bus.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let _bus = Process(bus);
    let command = |binary: &str| {
        let mut cmd = Command::new(binary);
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", root.path())
            .env("XDG_RUNTIME_DIR", root.path())
            .env("PIPEWIRE_RUNTIME_DIR", root.path())
            .env("DBUS_SESSION_BUS_ADDRESS", address.trim())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    };
    let _server = Process(command("pipewire").spawn().unwrap());
    let socket = root.path().join("pipewire-0");
    let deadline = Instant::now() + Duration::from_secs(60);
    while !socket.exists() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(socket.exists());
    let _manager = Process(command("wireplumber").spawn().unwrap());
    let source_process = Process(
        command("gst-launch-1.0")
            .args([
                "videotestsrc",
                "is-live=true",
                "!",
                "video/x-raw,format=BGRA,width=64,height=64,framerate=2/1",
                "!",
                "pipewiresink",
                "mode=provide",
                "stream-properties=props,media.name=kwin-screencast-test",
            ])
            .spawn()
            .unwrap(),
    );
    let (node, serial) = find_source(&command);
    let fd: OwnedFd = UnixStream::connect(socket).unwrap().into();
    let (identity_tx, identity_rx) = mpsc::channel();
    let (decision_tx, decision_rx) = mpsc::channel();
    let (buffer_tx, buffer_rx) = mpsc::channel();
    let service = Arc::new(crate::Service::on_demand());
    let worker_service = Arc::clone(&service);
    let copies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_copies = Arc::clone(&copies);
    let (result_tx, result_rx) = mpsc::channel();
    let (change_tx, change_rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = Arc::clone(&cancel);
    let worker = thread::spawn(move || {
        let result = crate::stream::run(
            fd,
            crate::stream::Target {
                id: node,
                serial: Some(serial),
                window: true,
            },
            1,
            &worker_cancel,
            identity_tx,
            decision_rx,
            move |received_at, copy| {
                worker_service.receive_test_frame(1, received_at, &|| {
                    worker_copies.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    copy()
                });
                let _ = buffer_tx.send(());
            },
            Arc::new(move |lost| {
                if lost {
                    let _ = change_tx.send(());
                }
            }),
        );
        let _ = result_tx.send(result);
    });
    let source = identity_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("selected node identity")
        .unwrap();
    assert_eq!(source.media_name.as_deref(), Some("kwin-screencast-test"));
    decision_tx.send(true).unwrap();
    let source = identity_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("stream readiness")
        .unwrap();
    service.set_test_source(source);
    buffer_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("idle frames arrive without copying");
    assert_eq!(copies.load(std::sync::atomic::Ordering::Relaxed), 0);
    let frame = service
        .frame(1, Duration::from_secs(8))
        .unwrap_or_else(|e| {
            panic!(
                "MemFd frame: {e:?}, worker result: {:?}",
                result_rx.recv_timeout(Duration::from_secs(2))
            )
        });
    assert_eq!((frame.size.width, frame.size.height), (64, 64));
    assert!(frame.data.iter().any(|byte| *byte != 0));
    let after_request = copies.load(std::sync::atomic::Ordering::Relaxed);
    while buffer_rx.try_recv().is_ok() {}
    buffer_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("idle capture keeps requeueing");
    assert_eq!(
        copies.load(std::sync::atomic::Ordering::Relaxed),
        after_request
    );
    drop(source_process);
    change_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("node loss notification");
    result_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("worker stopped")
        .unwrap_err();
    worker.join().unwrap();
}

fn find_source(command: &impl Fn(&str) -> Command) -> (u32, u64) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let output = command("pw-dump").stdout(Stdio::piped()).output().unwrap();
        if let Ok(values) = serde_json::from_slice::<serde_json::Value>(&output.stdout)
            && let Some(found) = values
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["info"]["props"]["media.name"] == "kwin-screencast-test")
        {
            break (
                found["id"].as_u64().unwrap() as u32,
                found["info"]["props"]["object.serial"].as_u64().unwrap(),
            );
        }
        assert!(Instant::now() < deadline, "private source did not appear");
        thread::sleep(Duration::from_millis(50));
    }
}
