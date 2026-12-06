// Keep the redirect target reachable and answer any unexpected follow promptly.
fn observed_redirects(
    listener: std::net::TcpListener,
    finished: std::sync::mpsc::Receiver<()>,
) -> usize {
    use std::io::Write;
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut count = 0;
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                count += 1;
                let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(1)));
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if !matches!(
                    finished.try_recv(),
                    Err(std::sync::mpsc::TryRecvError::Empty)
                ) {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "redirect probe timed out"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(error) => panic!("redirect probe failed: {error}"),
        }
    }
    count
}
