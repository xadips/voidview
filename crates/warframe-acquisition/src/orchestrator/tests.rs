use std::cell::{Cell, RefCell};
use std::sync::Arc;

use super::*;
use crate::{GameProcess, ReadableRegion, RegionScanPriority};

const ACCOUNT: &str = "00112233445566778899aabb";
const OLD: &str = "123456789012345670";
const NEW: &str = "123456789012345678";
const BASE: u64 = 0x10_0000;
const LEN: usize = 4 * 1024 * 1024;
const FIRST: usize = 1024 * 1024;
const SECOND: usize = 3 * 1024 * 1024;
const INVENTORY: &[u8] =
    br#"{"LastInventorySync":1,"Suits":[{"ItemType":"/Lotus/Powersuits/Test/Test"}]}"#;

/// One game process, its memory, and a server that accepts a single nonce.
struct Game {
    start_time: Cell<u64>,
    bytes: RefCell<Vec<u8>>,
    bytes_read: Cell<usize>,
    accepted: RefCell<&'static str>,
    refusal: RefCell<Result<Vec<u8>, AcquisitionError>>,
    requests: Cell<usize>,
}

impl Game {
    fn new() -> Self {
        let game = Self {
            start_time: Cell::new(1),
            bytes: RefCell::new(vec![0; LEN]),
            bytes_read: Cell::new(0),
            accepted: RefCell::new(OLD),
            refusal: RefCell::new(Ok(Vec::new())),
            requests: Cell::new(0),
        };
        game.place(FIRST, OLD);
        game
    }

    fn place(&self, offset: usize, nonce: &str) {
        let object = format!(r#"{{"Nonce":{nonce},"HUB":{{}},"id":"{ACCOUNT}","Token":"x"}}"#);
        self.bytes.borrow_mut()[offset..offset + object.len()].copy_from_slice(object.as_bytes());
    }

    fn erase(&self, offset: usize) {
        self.bytes.borrow_mut()[offset..offset + 256].fill(0);
    }

    fn acquire(&self, location: &Arc<LoginLocation>) -> Result<Cost, AcquisitionError> {
        self.bytes_read.set(0);
        self.requests.set(0);
        InventoryAcquirer::new(self, self, Server(self))
            .with_login_location(Arc::clone(location))
            .acquire(&CatalogIndex::default())
            .map_err(|failure| failure.error())?;
        Ok(Cost {
            scanned: self.bytes_read.get() >= LEN,
            requests: self.requests.get(),
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
struct Cost {
    scanned: bool,
    requests: usize,
}

const FULL: Cost = Cost {
    scanned: true,
    requests: 1,
};
const REMEMBERED: Cost = Cost {
    scanned: false,
    requests: 1,
};

impl ProcessDiscovery for Game {
    fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
        Ok(Some(GameProcess {
            pid: 7,
            start_time_ticks: Some(self.start_time.get()),
        }))
    }
}

impl MemoryReader for Game {
    fn readable_regions(&self, _: &GameProcess) -> Result<Vec<ReadableRegion>, AcquisitionError> {
        Ok(vec![ReadableRegion::classified(
            BASE,
            LEN,
            RegionScanPriority::WritableAnonymous,
        )])
    }

    fn read_at(
        &self,
        _: &GameProcess,
        address: u64,
        output: &mut [u8],
    ) -> Result<usize, AcquisitionError> {
        // An address before the region is an unmapped page.
        let Some(start) = address.checked_sub(BASE) else {
            return Ok(0);
        };
        let start = usize::try_from(start).unwrap();
        let bytes = self.bytes.borrow();
        let count = output.len().min(bytes.len().saturating_sub(start));
        output[..count].copy_from_slice(&bytes[start..start + count]);
        self.bytes_read.set(self.bytes_read.get() + count);
        Ok(count)
    }
}

struct Server<'a>(&'a Game);

impl InventoryTransport for Server<'_> {
    fn fetch(&self, authorization: &InventoryAuthorization) -> Result<Vec<u8>, AcquisitionError> {
        self.0.requests.set(self.0.requests.get() + 1);
        if authorization.nonce() == *self.0.accepted.borrow() {
            Ok(INVENTORY.to_vec())
        } else {
            self.0.refusal.borrow().clone()
        }
    }
}

#[test]
fn a_second_refresh_reads_only_the_remembered_login() {
    let game = Game::new();
    let location = Arc::default();
    assert_eq!(game.acquire(&location), Ok(FULL));
    assert_eq!(game.acquire(&location), Ok(REMEMBERED));
    assert!(game.bytes_read.get() < 8192);
}

#[test]
fn a_login_at_the_edge_of_its_region_is_remembered() {
    for offset in [0, LEN - 256] {
        let game = Game::new();
        game.erase(FIRST);
        game.place(offset, OLD);
        let location = Arc::default();
        assert_eq!(game.acquire(&location), Ok(FULL));
        assert_eq!(game.acquire(&location), Ok(REMEMBERED));
    }
}

#[test]
fn a_nonce_rewritten_in_place_is_read_fresh() {
    let game = Game::new();
    let location = Arc::default();
    game.acquire(&location).unwrap();
    game.place(FIRST, NEW);
    *game.accepted.borrow_mut() = NEW;
    assert_eq!(game.acquire(&location), Ok(REMEMBERED));
}

#[test]
fn a_moved_login_is_scanned_for_and_remembered_again() {
    let game = Game::new();
    let location = Arc::default();
    game.acquire(&location).unwrap();
    game.erase(FIRST);
    game.place(SECOND, OLD);
    assert_eq!(game.acquire(&location), Ok(FULL));
    assert_eq!(game.acquire(&location), Ok(REMEMBERED));
}

#[test]
fn a_restarted_game_with_the_same_pid_is_scanned() {
    let game = Game::new();
    let location = Arc::default();
    game.acquire(&location).unwrap();
    game.start_time.set(2);
    assert_eq!(game.acquire(&location), Ok(FULL));
}

#[test]
fn a_refused_old_login_falls_back_to_the_current_one() {
    // An old ticket can come back as an empty success or as a failed request.
    for refusal in [
        Ok(Vec::new()),
        Err(AcquisitionError::InventoryRequestFailed),
    ] {
        let game = Game::new();
        *game.refusal.borrow_mut() = refusal;
        let location = Arc::default();
        game.acquire(&location).unwrap();
        game.place(SECOND, NEW);
        *game.accepted.borrow_mut() = NEW;
        let retried = Cost {
            scanned: true,
            requests: 2,
        };
        assert_eq!(game.acquire(&location), Ok(retried));
        assert_eq!(game.acquire(&location), Ok(REMEMBERED));
    }
}

#[test]
fn an_unchanged_login_is_not_sent_twice_when_the_server_fails() {
    let game = Game::new();
    let location = Arc::default();
    game.acquire(&location).unwrap();
    *game.accepted.borrow_mut() = "";
    *game.refusal.borrow_mut() = Err(AcquisitionError::InventoryRequestFailed);
    assert_eq!(
        game.acquire(&location),
        Err(AcquisitionError::InventoryRequestFailed)
    );
    assert_eq!(game.requests.get(), 1);

    *game.accepted.borrow_mut() = OLD;
    assert_eq!(game.acquire(&location), Ok(REMEMBERED));
}

#[test]
fn a_login_the_server_never_accepted_is_not_remembered() {
    let game = Game::new();
    *game.accepted.borrow_mut() = NEW;
    let location = Arc::default();
    assert!(game.acquire(&location).is_err());
    *game.accepted.borrow_mut() = OLD;
    assert_eq!(game.acquire(&location), Ok(FULL));
}
