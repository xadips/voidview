use std::cell::Cell;

use warframe_acquisition::{
    AcquisitionError, AcquisitionStage, CatalogIndex, GameProcess, InventoryAcquirer,
    InventoryAuthorization, InventoryTransport, MemoryReader, ProcessDiscovery, ReadableRegion,
    RegionScanPriority, StageState,
};

struct Discovery(Result<Option<GameProcess>, AcquisitionError>);
impl ProcessDiscovery for Discovery {
    fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
        self.0
    }
}

struct LauncherOnlyDiscovery;
impl ProcessDiscovery for LauncherOnlyDiscovery {
    fn discover(&self) -> Result<Option<GameProcess>, AcquisitionError> {
        Ok(None)
    }
    fn launcher_present(&self) -> bool {
        true
    }
}

struct Memory(Vec<u8>);
impl MemoryReader for Memory {
    fn readable_regions(&self, _: &GameProcess) -> Result<Vec<ReadableRegion>, AcquisitionError> {
        Ok(vec![ReadableRegion::classified(
            0x1000,
            self.0.len(),
            RegionScanPriority::WritableAnonymous,
        )])
    }
    fn read_at(
        &self,
        _: &GameProcess,
        address: u64,
        output: &mut [u8],
    ) -> Result<usize, AcquisitionError> {
        let start = usize::try_from(address - 0x1000).unwrap();
        let count = output.len().min(self.0.len().saturating_sub(start));
        output[..count].copy_from_slice(&self.0[start..start + count]);
        Ok(count)
    }
}

struct Transport {
    calls: Cell<usize>,
    body: Result<Vec<u8>, AcquisitionError>,
}
impl InventoryTransport for Transport {
    fn fetch(&self, _: &InventoryAuthorization) -> Result<Vec<u8>, AcquisitionError> {
        self.calls.set(self.calls.get() + 1);
        self.body.clone()
    }
}

fn auth_memory() -> Vec<u8> {
    let fixture = include_bytes!("fixtures/authorization-url-encoded.bin");
    [fixture.as_slice(), fixture.as_slice(), fixture.as_slice()].concat()
}

fn inventory() -> Vec<u8> {
    br#"{"LastInventorySync":1,"Suits":[{"ItemType":"/Lotus/Powersuits/Test/Test"}],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],"Recipes":[],"PendingRecipes":[],"XPInfo":[],"SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],"SentinelWeapons":[],"KubrowPets":[],"OperatorAmps":[],"MechSuits":[]}"#.to_vec()
}

fn catalog() -> CatalogIndex {
    CatalogIndex::from_wfcd_json(br#"[{"uniqueName":"/Lotus/Powersuits/Test/Test","name":"Test Frame","type":"Warframe","category":"Warframes","masterable":true}]"#).unwrap()
}

#[test]
fn acquires_one_coherent_snapshot_through_all_stages() {
    let transport = Transport {
        calls: Cell::new(0),
        body: Ok(inventory()),
    };
    let acquirer = InventoryAcquirer::new(
        Discovery(Ok(Some(GameProcess::new(7)))),
        Memory(auth_memory()),
        transport,
    );
    let result = acquirer.acquire(&catalog()).unwrap();
    assert_eq!(result.snapshot().entries().len(), 1);
    assert_eq!(result.snapshot().entries()[0].item.name, "Test Frame");
    assert!(result.health().is_successful());
}

#[test]
fn failure_reports_the_exact_stage_and_does_not_fetch_later_stages() {
    let transport = Transport {
        calls: Cell::new(0),
        body: Ok(inventory()),
    };
    let acquirer = InventoryAcquirer::new(Discovery(Ok(None)), Memory(vec![]), transport);
    let failure = acquirer.acquire(&catalog()).unwrap_err();
    assert_eq!(failure.error(), AcquisitionError::GameNotRunning);
    assert_eq!(
        failure.health().stages()[0].stage(),
        AcquisitionStage::GameDiscovery
    );
    assert_eq!(failure.health().stages()[0].state(), StageState::Idle);
    assert_eq!(acquirer.transport().calls.get(), 0);
    assert!(!format!("{failure:?}").contains("0123456789abcdef"));
}

#[test]
fn a_launcher_seen_through_a_reference_is_reported_rather_than_a_bare_absence() {
    let discovery = LauncherOnlyDiscovery;
    let transport = Transport {
        calls: Cell::new(0),
        body: Ok(inventory()),
    };
    // Exercise the blanket `&T` `ProcessDiscovery` implementation.
    let acquirer = InventoryAcquirer::new(&discovery, Memory(vec![]), transport);

    let failure = acquirer.acquire(&catalog()).unwrap_err();

    assert_eq!(failure.error(), AcquisitionError::LauncherRunning);
}

#[test]
fn rivens_ride_along_with_the_snapshot_and_stay_out_of_the_failure_reports() {
    let body = br#"{"LastInventorySync":1,"Suits":[{"ItemType":"/Lotus/Powersuits/Test/Test"}],"RawUpgrades":[{"ItemType":"/Lotus/Upgrades/Mods/Randomized/RawPistolRandomMod","ItemCount":2}],"Upgrades":[{"ItemType":"/Lotus/Upgrades/Mods/Randomized/LotusPistolRandomModRare","UpgradeFingerprint":"{\"compat\":\"/Lotus/Weapons/Tenno/Pistol/Lato\"}"}]}"#.to_vec();
    let acquirer = InventoryAcquirer::new(
        Discovery(Ok(Some(GameProcess::new(7)))),
        Memory(auth_memory()),
        Transport {
            calls: Cell::new(0),
            body: Ok(body),
        },
    );
    let result = acquirer.acquire(&catalog()).unwrap();
    assert_eq!(result.riven_holdings().rows().len(), 1);
    assert_eq!(
        result
            .riven_holdings()
            .veiled()
            .get("/Lotus/Upgrades/Mods/Randomized/RawPistolRandomMod"),
        Some(&2)
    );
    assert!(
        !format!("{result:?}").contains("Lato"),
        "a result's Debug carries no fingerprint"
    );
}

fn account_memory(account: &str, nonce: &str) -> Vec<u8> {
    let candidate = format!("noise?accountId={account}&nonce={nonce}&platform=synthetic ");
    candidate.repeat(3).into_bytes()
}

fn identified(
    memory: Vec<u8>,
    body: Result<Vec<u8>, AcquisitionError>,
    seed: &zeroize::Zeroizing<[u8; 32]>,
) -> Result<warframe_acquisition::IdentifiedAcquisition, warframe_acquisition::AcquisitionFailure> {
    InventoryAcquirer::new(
        Discovery(Ok(Some(GameProcess::new(7)))),
        Memory(memory),
        Transport {
            calls: Cell::new(0),
            body,
        },
    )
    .acquire_identified(&catalog(), seed)
}

#[test]
fn verified_account_identity_is_stable_across_switches_and_nonce_rotation() {
    let seed = zeroize::Zeroizing::new([42; 32]);
    let a = "00112233445566778899aabb";
    let b = "ffeeddccbbaa998877665544";
    let result_a = identified(
        account_memory(a, "123456789012345678"),
        Ok(inventory()),
        &seed,
    )
    .unwrap();
    let debug = format!("{result_a:?}");
    let (_, first_a) = result_a.into_parts();
    let (_, account_b) = identified(
        account_memory(b, "123456789012345678"),
        Ok(inventory()),
        &seed,
    )
    .unwrap()
    .into_parts();
    let (_, second_a) = identified(
        account_memory("00112233445566778899AABB", "876543210987654321"),
        Ok(inventory()),
        &seed,
    )
    .unwrap()
    .into_parts();
    assert_eq!(first_a, second_a);
    assert_ne!(first_a, account_b);
    let folder = first_a.folder_component();
    assert_eq!(folder.len(), 64);
    assert!(
        folder
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    );
    assert!(!debug.contains(a));
    assert!(!debug.contains(&folder));
    assert!(!format!("{first_a:?}").contains(&folder));
    let other_seed = zeroize::Zeroizing::new([43; 32]);
    let (_, other_install) = identified(
        account_memory(a, "123456789012345678"),
        Ok(inventory()),
        &other_seed,
    )
    .unwrap()
    .into_parts();
    assert_ne!(first_a, other_install);
}

#[test]
fn no_identity_is_returned_when_inventory_or_authorization_fails() {
    let seed = zeroize::Zeroizing::new([42; 32]);
    let memory = account_memory("00112233445566778899aabb", "123456789012345678");
    assert!(
        identified(
            memory.clone(),
            Err(AcquisitionError::InventoryRequestFailed),
            &seed
        )
        .is_err()
    );
    assert!(identified(memory.clone(), Ok(b"not json".to_vec()), &seed).is_err());
    let ambiguous = [
        memory,
        account_memory("ffeeddccbbaa998877665544", "876543210987654321"),
    ]
    .concat();
    let error = identified(ambiguous, Ok(inventory()), &seed).unwrap_err();
    assert_eq!(error.error(), AcquisitionError::AuthorizationAmbiguous);
}

#[test]
fn cancelled_transport_cannot_return_an_identified_result() {
    struct Cancelled;
    impl warframe_acquisition::InventoryCancellation for Cancelled {
        fn is_cancelled(&self) -> bool {
            true
        }
        fn cancelled(
            &self,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
            Box::pin(async {})
        }
    }
    struct CancelledTransport;
    impl InventoryTransport for CancelledTransport {
        fn fetch(&self, auth: &InventoryAuthorization) -> Result<Vec<u8>, AcquisitionError> {
            self.fetch_cancellable(auth, &Cancelled)
        }
    }
    let acquirer = InventoryAcquirer::new(
        Discovery(Ok(Some(GameProcess::new(7)))),
        Memory(account_memory(
            "00112233445566778899aabb",
            "123456789012345678",
        )),
        CancelledTransport,
    );
    let error = acquirer
        .acquire_identified(&catalog(), &zeroize::Zeroizing::new([42; 32]))
        .unwrap_err();
    assert_eq!(error.error(), AcquisitionError::InventoryRequestFailed);
}
