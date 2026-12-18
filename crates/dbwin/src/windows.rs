use std::io;
use std::ptr::{null, null_mut};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE,
    UnmapViewOfFile,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, SetEvent,
    WaitForMultipleObjects,
};

const SYNCHRONIZE: u32 = 0x0010_0000;
const IDLE_RECOVERY_MS: u32 = 2_000;

struct Handle(HANDLE);
// SAFETY: handles are uniquely owned, transferable kernel references and closed once.
unsafe impl Send for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Handle owns a valid handle and drops it exactly once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn checked(raw: HANDLE) -> io::Result<Handle> {
    if raw.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(Handle(raw))
    }
}
fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(Some(0)).collect()
}
fn unique(raw: HANDLE) -> io::Result<Handle> {
    // SAFETY: called immediately after the creating Win32 call on this thread.
    let existing = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
    let h = checked(raw)?;
    if existing {
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "DBWIN is already in use",
        ))
    } else {
        Ok(h)
    }
}
// The ready event is released even when startup fails or a worker unwinds.
struct Ready {
    handle: Handle,
}
impl Ready {
    fn signal(&self) -> bool {
        // SAFETY: this wrapper owns a valid event handle.
        unsafe { SetEvent(self.handle.0) != 0 }
    }
}
impl Drop for Ready {
    fn drop(&mut self) {
        self.signal();
    }
}

struct View(MEMORY_MAPPED_VIEW_ADDRESS);
// SAFETY: the mapped view is transferred to one worker and unmapped only after it exits.
unsafe impl Send for View {}
impl Drop for View {
    fn drop(&mut self) {
        // SAFETY: the view is a successful mapping, unmapped exactly once.
        unsafe {
            UnmapViewOfFile(self.0);
        }
    }
}
struct State {
    _mapping: Handle,
    ready: Ready,
    data: Handle,
    stop: Handle,
    process: Handle,
    view: View,
}
impl State {
    fn open(pid: u32, started: u64, prefix: &str) -> io::Result<Self> {
        // SAFETY: all input pointers are valid for the duration of their Win32 calls.
        // Returned handles and the mapped view are wrapped immediately.
        unsafe {
            let process = checked(OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE,
                0,
                pid,
            ))?;
            let mut created = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            if GetProcessTimes(process.0, &mut created, &mut exit, &mut kernel, &mut user) == 0 {
                return Err(io::Error::last_os_error());
            }
            let ticks =
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            let seconds = ticks
                .checked_div(10_000_000)
                .and_then(|v| v.checked_sub(11_644_473_600));
            if seconds != Some(started) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "game process changed",
                ));
            }
            let ready_name = wide(&format!("{prefix}DBWIN_BUFFER_READY"));
            let data_name = wide(&format!("{prefix}DBWIN_DATA_READY"));
            let mapping_name = wide(&format!("{prefix}DBWIN_BUFFER"));
            let ready = Ready {
                handle: unique(CreateEventW(null(), 0, 0, ready_name.as_ptr()))?,
            };
            let data = unique(CreateEventW(null(), 0, 0, data_name.as_ptr()))?;
            let mapping = unique(CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                0,
                4096,
                mapping_name.as_ptr(),
            ))?;
            let view = MapViewOfFile(mapping.0, FILE_MAP_READ, 0, 0, 4096);
            if view.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            let view = View(view);
            let stop = checked(CreateEventW(null(), 1, 0, null()))?;
            Ok(Self {
                _mapping: mapping,
                ready,
                data,
                stop,
                process,
                view,
            })
        }
    }
}

pub struct Listener {
    receiver: Receiver<String>,
    stop: Handle,
    worker: Option<JoinHandle<()>>,
}
impl Listener {
    /// The callback must be fast, nonblocking and must not panic. Drop joins the worker.
    pub fn start(pid: u32, started: u64, accept: fn(&str) -> bool) -> io::Result<Self> {
        Self::start_named(pid, started, accept, "")
    }
    fn start_named(
        pid: u32,
        started: u64,
        accept: fn(&str) -> bool,
        prefix: &str,
    ) -> io::Result<Self> {
        let state = State::open(pid, started, prefix)?;
        // Duplicate stop ownership for the caller without closing the worker's handle.
        let mut duplicate: HANDLE = null_mut();
        // SAFETY: duplicate a valid owned event into an independently owned handle.
        unsafe {
            use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle};
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let current = GetCurrentProcess();
            if DuplicateHandle(
                current,
                state.stop.0,
                current,
                &mut duplicate,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        let stop = checked(duplicate)?;
        let (sender, receiver) = mpsc::sync_channel(256);
        let worker = thread::Builder::new()
            .name("dbwin".into())
            .spawn(move || state.run(pid, accept, sender))?;
        Ok(Self {
            receiver,
            stop,
            worker: Some(worker),
        })
    }
    pub fn try_recv(&self) -> Result<String, TryRecvError> {
        self.receiver.try_recv()
    }
}
impl State {
    fn run(self, pid: u32, accept: fn(&str) -> bool, sender: mpsc::SyncSender<String>) {
        let state = self;
        let handles = [state.stop.0, state.process.0, state.data.0];
        // SAFETY: each handle remains owned by state throughout the wait. The shared
        // view is mapped for 4096 bytes and is read through raw pointers. The protocol
        // grants the reader access after DATA_READY until BUFFER_READY is signalled.
        unsafe {
            if !state.ready.signal() {
                return;
            }
            loop {
                let result = WaitForMultipleObjects(3, handles.as_ptr(), 0, IDLE_RECOVERY_MS);
                if result == WAIT_TIMEOUT {
                    // A producer can die after taking READY or fail to signal DATA.
                    // DBWIN cannot distinguish that from a paused producer.
                    if !state.ready.signal() {
                        break;
                    }
                    continue;
                }
                if result != WAIT_OBJECT_0 + 2 {
                    break;
                }
                let base = state.view.0.Value.cast::<u8>();
                let mut source = [0u8; 4];
                std::ptr::copy_nonoverlapping(base, source.as_mut_ptr(), source.len());
                let mut snapshot = [0u8; 4092];
                let matches = u32::from_ne_bytes(source) == pid;
                if matches {
                    std::ptr::copy_nonoverlapping(
                        base.add(4),
                        snapshot.as_mut_ptr(),
                        snapshot.len(),
                    );
                }
                // Signal before decoding, running the callback or queueing.
                if !state.ready.signal() {
                    break;
                }
                if matches && let Some(end) = snapshot.iter().position(|b| *b == 0) {
                    let text = String::from_utf8_lossy(&snapshot[..end]);
                    for line in text.lines() {
                        if accept(line) {
                            let _ = sender.try_send(line.to_owned());
                        }
                    }
                }
            }
        }
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: stop is a valid owned event until the worker joins.
        unsafe {
            SetEvent(self.stop.0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Memory::MapViewOfFile;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, WaitForSingleObject,
    };

    fn accepts(s: &str) -> bool {
        s.contains("reward")
    }
    fn start_time() -> u64 {
        unsafe {
            let mut a = FILETIME::default();
            let mut b = FILETIME::default();
            let mut c = FILETIME::default();
            let mut d = FILETIME::default();
            assert_ne!(
                GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut c, &mut d),
                0
            );
            (((a.dwHighDateTime as u64) << 32) | a.dwLowDateTime as u64) / 10_000_000
                - 11_644_473_600
        }
    }
    #[test]
    fn refuses_existing_mapping_and_data_event() {
        let pid = unsafe { GetCurrentProcessId() };
        for object in ["DBWIN_BUFFER", "DBWIN_DATA_READY"] {
            let prefix = format!("Local\\VoidviewCollision{pid}_{object}_");
            let name = wide(&format!("{prefix}{object}"));
            // SAFETY: private per-process object names and valid Win32 arguments.
            let occupied = unsafe {
                if object == "DBWIN_BUFFER" {
                    checked(CreateFileMappingW(
                        INVALID_HANDLE_VALUE,
                        null(),
                        PAGE_READWRITE,
                        0,
                        4096,
                        name.as_ptr(),
                    ))
                    .unwrap()
                } else {
                    checked(CreateEventW(null(), 0, 0, name.as_ptr())).unwrap()
                }
            };
            assert_eq!(
                Listener::start_named(pid, start_time(), accepts, &prefix)
                    .err()
                    .unwrap()
                    .kind(),
                io::ErrorKind::AlreadyExists
            );
            drop(occupied);
            assert!(Listener::start_named(pid, start_time(), accepts, &prefix).is_ok());
        }
    }

    #[test]
    fn private_protocol_filters_messages_rejects_conflicts_and_stops() {
        let pid = unsafe { GetCurrentProcessId() };
        let prefix = format!("Local\\VoidviewTest{pid}_");
        assert_eq!(
            Listener::start_named(pid, start_time() + 1, accepts, &prefix)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::NotFound
        );
        let listener = Listener::start_named(pid, start_time(), accepts, &prefix).unwrap();
        assert_eq!(
            Listener::start_named(pid, start_time(), accepts, &prefix)
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        // Open the already-created private objects for a synthetic producer.
        unsafe {
            use windows_sys::Win32::System::Memory::{FILE_MAP_WRITE, OpenFileMappingW};
            use windows_sys::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW};
            let ready = checked(OpenEventW(
                SYNCHRONIZE | EVENT_MODIFY_STATE,
                0,
                wide(&format!("{prefix}DBWIN_BUFFER_READY")).as_ptr(),
            ))
            .unwrap();
            let signal = checked(OpenEventW(
                EVENT_MODIFY_STATE,
                0,
                wide(&format!("{prefix}DBWIN_DATA_READY")).as_ptr(),
            ))
            .unwrap();
            let mapping = checked(OpenFileMappingW(
                FILE_MAP_WRITE,
                0,
                wide(&format!("{prefix}DBWIN_BUFFER")).as_ptr(),
            ))
            .unwrap();
            let view = View(MapViewOfFile(mapping.0, FILE_MAP_WRITE, 0, 0, 4096));
            assert!(!view.0.Value.is_null());
            // Simulate a writer that acquired READY and never sent DATA.
            assert_eq!(WaitForSingleObject(ready.0, 1000), WAIT_OBJECT_0);
            assert_eq!(
                WaitForSingleObject(ready.0, IDLE_RECOVERY_MS + 1500),
                WAIT_OBJECT_0
            );
            assert_ne!(SetEvent(ready.0), 0);
            for (sender_pid, msg) in [
                (pid + 1, "reward foreign"),
                (pid, "unrelated"),
                (pid, "reward accepted"),
            ] {
                assert_eq!(WaitForSingleObject(ready.0, 1000), WAIT_OBJECT_0);
                let bytes = std::slice::from_raw_parts_mut(view.0.Value.cast::<u8>(), 4096);
                bytes[..4].copy_from_slice(&sender_pid.to_ne_bytes());
                bytes[4..4 + msg.len()].copy_from_slice(msg.as_bytes());
                bytes[4 + msg.len()] = 0;
                assert_ne!(SetEvent(signal.0), 0);
            }
            // An unterminated record must be discarded and release the producer.
            assert_eq!(WaitForSingleObject(ready.0, 1000), WAIT_OBJECT_0);
            let bytes = std::slice::from_raw_parts_mut(view.0.Value.cast::<u8>(), 4096);
            bytes[..4].copy_from_slice(&pid.to_ne_bytes());
            bytes[4..].fill(b'x');
            assert_ne!(SetEvent(signal.0), 0);
            // Fill the bounded channel and verify the protocol keeps making progress.
            for _ in 0..300 {
                assert_eq!(WaitForSingleObject(ready.0, 1000), WAIT_OBJECT_0);
                let bytes = std::slice::from_raw_parts_mut(view.0.Value.cast::<u8>(), 4096);
                bytes[..4].copy_from_slice(&pid.to_ne_bytes());
                bytes[4..20].copy_from_slice(b"reward pressure\0");
                assert_ne!(SetEvent(signal.0), 0);
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match listener.try_recv() {
                    Ok(line) => {
                        assert_eq!(line, "reward accepted");
                        break;
                    }
                    Err(TryRecvError::Empty) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(5))
                    }
                    other => panic!("missing accepted line: {other:?}"),
                }
            }
        }
        drop(listener);
        assert!(Listener::start_named(pid, start_time(), accepts, &prefix).is_ok());
    }
}
