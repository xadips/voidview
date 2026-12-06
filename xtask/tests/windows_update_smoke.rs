#![cfg(windows)]

#[path = "../../crates/ui/src/windows_update.rs"]
mod windows_update;

#[test]
#[ignore = "requires a managed Voidview installation and a local release feed"]
fn install_full_update() {
    use std::env;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use windows_update::{AvailableUpdate, Installation};

    let feed = PathBuf::from(env::var_os("VOIDVIEW_TEST_WINDOWS_UPDATE_FEED").expect("local feed"));
    let exe =
        PathBuf::from(env::var_os("VOIDVIEW_TEST_WINDOWS_UPDATE_INSTALL").expect("installed exe"));
    assert!(feed.is_absolute() && feed.is_dir() && exe.is_absolute());
    let local = exe
        .ancestors()
        .nth(4)
        .expect("temporary LocalAppData ancestor");
    let install = Installation::at(&exe, local, "0.0.0").expect("managed install");
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/", server.local_addr().unwrap());
    let serve = std::thread::spawn(move || {
        for request in server.incoming().take(2) {
            let mut socket = request.unwrap();
            let mut line = String::new();
            BufReader::new(&socket).read_line(&mut line).unwrap();
            let name = line
                .split_whitespace()
                .nth(1)
                .unwrap()
                .trim_start_matches('/');
            assert!(
                name == "windows-update.json"
                    || (name.starts_with("voidview-") && name.ends_with(".zip"))
            );
            assert!(!name.contains(['/', '\\']));
            let body = std::fs::read(feed.join(name)).unwrap();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                body.len()
            )
            .unwrap();
            socket.write_all(&body).unwrap();
        }
    });
    let update = AvailableUpdate::check_feed(endpoint.parse().unwrap(), &install, false)
        .expect("check local update feed")
        .expect("a newer full package");
    println!("Applying Windows update {}", update.version());
    update
        .install(&install, || Ok(()))
        .expect("verify and install update");
    serve.join().unwrap();
    install
        .restart(&["--renderer", "software", "--fake"])
        .expect("restart new Voidview");
}
