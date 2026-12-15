//! Slice construction and publication through the fake backend.
use crate::setup::setup;
use crate::wait::{WAIT, wait_until};

use std::sync::{Arc, mpsc};

use local_store::{SnapshotInstant, SnapshotMeta};
use runtime::access::{AccessIntent, AccessMode};
use runtime::collection::{
    CatalogRead, CollectionIntent, CollectionRow, InventoryBackend, InventoryRead,
};
use runtime::fake::FakeBackend;
use runtime::{
    BackendError, Backends, CancelToken, HealthState, Intent, IntentError, Observation, Outcome,
    SliceId, Subscription,
};
use warframe_acquisition::{
    AcquisitionError, AcquisitionFailure, AcquisitionHealth, AcquisitionResult, CatalogIndex,
    CatalogLoadSource, InventoryJsonDecoder, MasteryEvidence, MasteryFacts,
};
use warframe_domain::{
    CatalogItem, Category, InventoryEntry, InventorySnapshot, ItemId, MasteryMark,
};

const EXCALIBUR: &str = "/Lotus/Powersuits/Excalibur/Excalibur";
const BRATON: &str = "/Lotus/Weapons/Tenno/Rifle/Braton";
const LATO: &str = "/Lotus/Weapons/Tenno/Pistol/Lato";
const SKANA: &str = "/Lotus/Weapons/Tenno/Melee/LongSword/LongSword";
const FURIS: &str = "/Lotus/Weapons/Tenno/Pistol/Furis";
const SERRATION: &str = "/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod";

/// One frame and four weapons the catalogue calls masterable, and a mod it does not.
const CATALOG: &[u8] = br#"[
  {"uniqueName":"/Lotus/Powersuits/Excalibur/Excalibur","name":"Excalibur","type":"Warframe","category":"Warframes","masterable":true},
  {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/Braton","name":"Braton","type":"Rifle","category":"Primary","masterable":true,"imageName":"Braton.png"},
  {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/Lato","name":"Lato","type":"Pistol","category":"Secondary","masterable":true},
  {"uniqueName":"/Lotus/Weapons/Tenno/Melee/LongSword/LongSword","name":"Skana","type":"Melee","category":"Melee","masterable":true},
  {"uniqueName":"/Lotus/Weapons/Tenno/Pistol/Furis","name":"Furis","type":"Pistol","category":"Secondary","masterable":true},
  {"uniqueName":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","name":"Serration","type":"Rifle Mod","category":"Mods","masterable":false,"fusionLimit":10}
]"#;

const GUANDAO: &str = "/Lotus/Weapons/Tenno/Melee/Polearms/GuandaoPrime";
const GUANDAO_JSON: &str = r#"[{"uniqueName": "/Lotus/Weapons/Tenno/Melee/Polearms/GuandaoPrime",
  "name": "Guandao Prime", "category": "Melee", "type": "Melee", "masterable": true,
  "tradable": false, "masteryReq": 12, "maxLevelCap": 30, "components": [
  {"uniqueName": "/Lotus/Types/Recipes/Weapons/GuandaoPrimeBlueprint", "name": "Blueprint",
   "itemCount": 1, "tradable": true, "ducats": 45, "imageName": "blueprint.png"},
  {"uniqueName": "/Lotus/Types/Recipes/Weapons/WeaponParts/GuandaoPrimeBlade", "name": "Blade",
   "itemCount": 2, "tradable": true, "ducats": 15, "imageName": "GenericWeaponPrimeBlade.png"},
  {"uniqueName": "/Lotus/Types/Recipes/Weapons/WeaponParts/GuandaoPrimeHandle", "name": "Handle",
   "itemCount": 1, "tradable": true, "ducats": 100, "imageName": "GenericWeaponPrimeHandle.png"}]}]"#;

fn catalog() -> Arc<CatalogIndex> {
    Arc::new(CatalogIndex::from_wfcd_json(CATALOG).expect("catalog parses"))
}

fn guandao_catalog() -> Arc<CatalogIndex> {
    Arc::new(CatalogIndex::from_wfcd_json(GUANDAO_JSON.as_bytes()).expect("catalog parses"))
}

fn item(id: &str, name: &str, category: Category, quantity: u32, mastered: bool) -> CollectionRow {
    CollectionRow {
        id: id.into(),
        name: name.into(),
        quantity,
        mastered,
        category: Some(category),
        ..CollectionRow::default()
    }
}

fn saved(rows: Vec<CollectionRow>) -> InventoryRead {
    InventoryRead {
        rows,
        meta: Some(SnapshotMeta::fake("synced").expect("meta")),
        ..InventoryRead::default()
    }
}

fn ids(rows: &[CollectionRow]) -> Vec<&str> {
    rows.iter().map(|row| row.id.as_str()).collect()
}

fn by_id<'a>(rows: &'a [CollectionRow], id: &str) -> &'a CollectionRow {
    rows.iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("{id} is listed"))
}

fn total(
    category: Category,
    mastered: usize,
    total: usize,
) -> runtime::slices::MasteryCategoryTotal {
    runtime::slices::MasteryCategoryTotal {
        category,
        mastered,
        total,
    }
}

struct SessionKind;
type Session = crate::session::Session<SessionKind>;

impl Session {
    fn start(fake: FakeBackend) -> Self {
        Self::with_backends(Arc::new(fake), |backends| backends)
    }

    fn with_backends(fake: Arc<FakeBackend>, adjust: impl FnOnce(Backends) -> Backends) -> Self {
        let backends = adjust(fake.backends());
        Self::new(fake, backends)
    }

    fn run(&mut self, intent: impl Into<Intent>) -> Outcome {
        let id = self.runtime.dispatch(intent);
        let outcome = self.finish(id);
        self.settle();
        outcome
    }

    fn refresh(&mut self) -> Outcome {
        self.run(CollectionIntent::RefreshInventory)
    }

    fn set_mode(&mut self, mode: AccessMode) {
        assert_eq!(self.run(AccessIntent::SetAccessMode(mode)), Outcome::Done);
    }

    /// Sends `observation` as the running monitor would; needs a mode that observes the process.
    fn observe(&self, observation: Observation) {
        wait_until("the monitor sink", || !self.fake.monitor_sinks().is_empty());
        let sink = self.fake.monitor_sinks().pop().expect("a monitor ran");
        assert!(sink.send(observation));
    }

    fn epochs(&self) -> [u64; SliceId::ALL.len()] {
        let snapshot = self.snapshot();
        SliceId::ALL.map(|id| snapshot.epoch(id).get())
    }
}

fn epoch_of(epochs: [u64; SliceId::ALL.len()], id: SliceId) -> u64 {
    epochs[SliceId::ALL.iter().position(|i| *i == id).expect("listed")]
}

// ---- mastery_checklist -------------------------------------------------------------------
#[test]
fn kitguns_and_amps_show_owned_builds_without_counting_loose_parts() {
    use runtime::collection::{ChecklistOwnership, CollectionQuery};
    const CATCHMOON: &str = "/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart";
    const SPORELACER: &str =
        "/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelEgg/InfModularBarrelEggPart";
    const RAPLAK: &str =
        "/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartA";
    const CANTIC: &str =
        "/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Barrel/CorpAmpSet1BarrelPartA";
    const HANDLE: &str = "/Lotus/Weapons/Infested/Pistols/InfKitGun/Handles/InfPrimaryHandle/InfModularPrimaryHandlePart";
    let catalogue = Arc::new(CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/SolarisUnited/Secondary/SUModularSecondarySet1/Barrel/SUModularSecondaryBarrelAPart","name":"Catchmoon","type":"Kitgun Component","category":"Misc","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Infested/Pistols/InfKitGun/Barrels/InfBarrelEgg/InfModularBarrelEggPart","name":"Sporelacer","type":"Pistol","category":"Misc","masterable":false},
      {"uniqueName":"/Lotus/Weapons/Sentients/OperatorAmplifiers/Set1/Barrel/SentAmpSet1BarrelPartA","name":"Raplak Prism","type":"Amp","category":"Misc","masterable":false},
      {"uniqueName":"/Lotus/Weapons/Corpus/OperatorAmplifiers/Set1/Barrel/CorpAmpSet1BarrelPartA","name":"Cantic Prism","type":"Amp","category":"Misc","masterable":false},
      {"uniqueName":"/Lotus/Weapons/Infested/Pistols/InfKitGun/Handles/InfPrimaryHandle/InfModularPrimaryHandlePart","name":"Palmaris","type":"Pistol","category":"Misc"}
    ]"#).unwrap());
    let payload = serde_json::json!({"LastInventorySync":1,
        "LongGuns":[{"ItemType":"/Lotus/Weapons/SolarisUnited/Primary/LotusModularPrimaryShotgun", "ModularParts":[CATCHMOON, HANDLE]}],
        "Pistols":[], "OperatorAmps":[{"ItemType":"/Lotus/Weapons/Sentients/OperatorAmplifiers/OperatorAmpWeapon", "ModularParts":[RAPLAK]}],
        "MiscItems":[{"ItemType":SPORELACER,"ItemCount":2}, {"ItemType":HANDLE,"ItemCount":3}, {"ItemType":CANTIC,"ItemCount":1}],
        "XPInfo":[{"ItemType":CATCHMOON,"XP":450000}]});
    let (inventory, facts) = InventoryJsonDecoder::with_catalog(&catalogue)
        .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_catalog(catalogue.clone());
    fake.set_game_read(InventoryRead {
        rows: inventory
            .entries()
            .iter()
            .map(CollectionRow::from)
            .collect(),
        facts: Some(facts),
        ..Default::default()
    });
    let mut session = Session::start(fake);
    session.run(CollectionIntent::SetQuery(CollectionQuery {
        catalogue: true,
        ..Default::default()
    }));
    session.refresh();
    let slices = session.snapshot().slices;
    let collection = &slices.collection;
    assert_eq!(
        by_id(&collection.rows, CATCHMOON).checklist_ownership,
        ChecklistOwnership::Owned
    );
    assert!(by_id(&collection.rows, CATCHMOON).mastered);
    assert_eq!(
        by_id(&collection.rows, RAPLAK).checklist_ownership,
        ChecklistOwnership::Owned
    );
    for path in [SPORELACER, CANTIC] {
        assert_eq!(
            by_id(&collection.rows, path).checklist_ownership,
            ChecklistOwnership::Unowned
        );
    }
    assert!(!ids(&collection.rows).contains(&HANDLE));
    let helper = runtime::mastery_helper::query(
        &slices.mastery,
        &catalogue,
        None,
        collection.mastery_helper_holdings.as_ref(),
        None,
    );
    assert_eq!(
        helper.iter().find(|row| row.path == RAPLAK).unwrap().state,
        runtime::mastery_helper::State::ToLevel
    );
    assert_eq!(
        helper.iter().find(|row| row.path == CANTIC).unwrap().state,
        runtime::mastery_helper::State::Missing
    );
}

#[test]
fn modular_companions_and_kdrives_use_assembled_ownership() {
    use runtime::collection::{ChecklistOwnership, CollectionQuery};
    const MOA: &str = "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadLambeo";
    const HOUND: &str = "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetParts/ZanukaPetPartHeadA";
    const DECK: &str = "/Lotus/Types/Vehicles/Hoverboard/HoverboardParts/PartComponents/HoverboardSolarisA/HoverboardSolarisADeck";
    const LOOSE: &str = "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetHeadOloro";
    const AUX: &str = "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetParts/MoaPetEngineArcotek";
    const MOA_BASE: &str = "/Lotus/Types/Friendly/Pets/MoaPets/MoaPetPowerSuit";
    const HOUND_BASE: &str = "/Lotus/Types/Friendly/Pets/ZanukaPets/ZanukaPetPowerSuit";
    const BOARD_BASE: &str = "/Lotus/Types/Vehicles/Hoverboard/HoverboardSuit";
    let catalogue = Arc::new(CatalogIndex::from_wfcd_json(serde_json::json!([
        {"uniqueName":MOA,"name":"Lambeo Moa","type":"Pets","category":"Pets","masterable":true},
        {"uniqueName":HOUND,"name":"Dorma Hound","type":"Pets","category":"Pets","masterable":true},
        {"uniqueName":DECK,"name":"Bad Baby","type":"K-Drive Component","category":"Misc","masterable":true},
        {"uniqueName":LOOSE,"name":"Oloro Moa","type":"Pets","category":"Pets","masterable":true}
    ]).to_string().as_bytes()).unwrap());
    let payload = serde_json::json!({"LastInventorySync":1,
        "MoaPets":[{"ItemType":MOA_BASE,"ModularParts":[MOA,AUX]},
                   {"ItemType":HOUND_BASE,"ModularParts":[HOUND]}],
        "Hoverboards":[{"ItemType":BOARD_BASE,"ModularParts":[DECK]}],
        "MiscItems":[{"ItemType":LOOSE,"ItemCount":5},{"ItemType":AUX,"ItemCount":2}],
        "XPInfo":[{"ItemType":LOOSE,"XP":1000}]});
    for complete in [true, false] {
        let mut payload = payload.clone();
        if !complete {
            payload.as_object_mut().unwrap().remove("MoaPets");
        }
        let (inventory, facts) = InventoryJsonDecoder::with_catalog(&catalogue)
            .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
            .unwrap();
        let fake = FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_catalog(catalogue.clone());
        fake.set_game_read(InventoryRead {
            rows: inventory
                .entries()
                .iter()
                .map(CollectionRow::from)
                .collect(),
            facts: Some(facts),
            ..Default::default()
        });
        let mut session = Session::start(fake);
        session.run(CollectionIntent::SetQuery(CollectionQuery {
            catalogue: true,
            ..Default::default()
        }));
        session.refresh();
        let slices = session.snapshot().slices;
        let collection = &slices.collection;
        let helper = runtime::mastery_helper::query(
            &slices.mastery,
            &catalogue,
            None,
            collection.mastery_helper_holdings.as_ref(),
            None,
        );
        assert_eq!(
            by_id(&collection.rows, LOOSE).checklist_ownership,
            if complete {
                ChecklistOwnership::Unowned
            } else {
                ChecklistOwnership::Unknown
            }
        );
        assert_eq!(
            helper.iter().find(|row| row.path == LOOSE).unwrap().state,
            if complete {
                runtime::mastery_helper::State::Missing
            } else {
                runtime::mastery_helper::State::Unknown
            }
        );
        for path in [AUX, MOA_BASE, HOUND_BASE, BOARD_BASE] {
            assert!(!ids(&collection.rows).contains(&path));
        }
        if complete {
            for path in [MOA, HOUND, DECK] {
                let row = by_id(&collection.rows, path);
                assert_eq!(
                    (row.quantity, row.checklist_ownership),
                    (1, ChecklistOwnership::Owned)
                );
                assert_eq!(
                    helper.iter().find(|row| row.path == path).unwrap().state,
                    runtime::mastery_helper::State::ToLevel
                );
            }
        }
    }
}

#[test]
fn assembled_zaws_show_owned_independently_of_loose_strikes_and_mastery() {
    use runtime::collection::{ChecklistOwnership, CollectionQuery};
    const BALLA: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipOne";
    const DEHTAT: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFive";
    const KRIPATH: &str = "/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/InfestedTipOne";
    const ALIAS: &str = "/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/PvPVariantTipFive";
    const BASE: &str = "/Lotus/Weapons/Ostron/Melee/LotusModularWeapon";
    let catalogue = Arc::new(CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipOne","name":"Balla","type":"Zaw Component","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/TipFive","name":"Dehtat","type":"Zaw Component","category":"Melee","masterable":true},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMelee01/Tip/PvPVariantTipFive","name":"Dehtat","type":"Zaw Component","category":"Melee","masterable":false},
      {"uniqueName":"/Lotus/Weapons/Ostron/Melee/ModularMeleeInfested/Tips/InfestedTipOne","name":"Plague Kripath","type":"Zaw Component","category":"Melee","masterable":true}
    ]"#).unwrap());
    let payload = serde_json::json!({"LastInventorySync":1,
        "Melee":[{"ItemType":BASE,"ModularParts":[BALLA]}, {"ItemType":BASE,"ModularParts":[DEHTAT]}],
        "MiscItems":[{"ItemType":KRIPATH,"ItemCount":5}],
        "XPInfo":[{"ItemType":BALLA,"XP":450000}]});
    let (inventory, facts) = InventoryJsonDecoder::with_catalog(&catalogue)
        .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    let fake = FakeBackend::new()
        .with_setup(setup(AccessMode::Full))
        .with_catalog(catalogue.clone());
    fake.set_game_read(InventoryRead {
        rows: inventory
            .entries()
            .iter()
            .map(CollectionRow::from)
            .collect(),
        facts: Some(facts),
        ..Default::default()
    });
    let mut session = Session::start(fake);
    session.run(CollectionIntent::SetQuery(CollectionQuery {
        catalogue: true,
        ..Default::default()
    }));
    session.refresh();
    let slices = session.snapshot().slices;
    let collection = &slices.collection;
    assert_eq!(
        by_id(&collection.rows, BALLA).checklist_ownership,
        ChecklistOwnership::Owned
    );
    assert!(by_id(&collection.rows, BALLA).mastered);
    assert_eq!(
        by_id(&collection.rows, DEHTAT).checklist_ownership,
        ChecklistOwnership::Owned
    );
    assert_eq!(
        by_id(&collection.rows, KRIPATH).checklist_ownership,
        ChecklistOwnership::Unowned
    );
    assert!(!ids(&collection.rows).contains(&ALIAS));
    assert!(!ids(&collection.rows).contains(&BASE));
    let helper = runtime::mastery_helper::query(
        &slices.mastery,
        &catalogue,
        None,
        collection.mastery_helper_holdings.as_ref(),
        None,
    );
    assert_eq!(
        helper.iter().find(|row| row.path == DEHTAT).unwrap().state,
        runtime::mastery_helper::State::ToLevel
    );
    assert_eq!(
        helper.iter().find(|row| row.path == KRIPATH).unwrap().state,
        runtime::mastery_helper::State::Missing
    );
}

#[test]
fn khora_companions_are_excluded_from_saved_collection_and_mastery() {
    use runtime::collection::CollectionQuery;

    const VENARI: &str = "/Lotus/Powersuits/Khora/Kavat/KhoraKavatPowerSuit";
    const VENARI_PRIME: &str = "/Lotus/Powersuits/Khora/Kavat/KhoraPrimeKavatPowerSuit";
    const KHORA: &str = "/Lotus/Powersuits/Khora/Khora";
    const KHORA_PRIME: &str = "/Lotus/Powersuits/Khora/KhoraPrime";
    // The Prime companion is absent from the catalogue, as it can be in an older cache.
    let catalogue = Arc::new(CatalogIndex::from_wfcd_json(br#"[
      {"uniqueName":"/Lotus/Powersuits/Khora/Kavat/KhoraKavatPowerSuit","name":"Venari","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Khora/Khora","name":"Khora","type":"Warframe","category":"Warframes","masterable":true},
      {"uniqueName":"/Lotus/Powersuits/Khora/KhoraPrime","name":"Khora Prime","type":"Warframe","category":"Warframes","masterable":true}
    ]"#).unwrap());
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(vec![
                item(VENARI, "Venari", Category::Frame, 1, false),
                item(VENARI_PRIME, "Venari Prime", Category::Frame, 1, true),
                item(KHORA, "Khora", Category::Frame, 1, false),
            ]))
            .with_catalog(catalogue),
    );
    session.run(CollectionIntent::SetQuery(CollectionQuery {
        catalogue: true,
        ..Default::default()
    }));
    let slices = session.snapshot().slices;
    assert_eq!(ids(&slices.collection.rows), [KHORA, KHORA_PRIME]);
    assert_eq!(ids(&slices.mastery.items), [KHORA, KHORA_PRIME]);
    assert!(
        slices
            .mastery
            .totals
            .contains(&total(Category::Frame, 0, 2))
    );
}

#[test]
fn the_checklist_lists_what_the_account_has_never_mastered() {
    let rows = vec![
        item(SERRATION, "Serration", Category::Mod, 12, false),
        item(SKANA, "Skana", Category::Weapon, 1, false),
        // Mastered, then sold: progress the profile keeps, not a row for the list.
        item(LATO, "Lato", Category::Weapon, 0, true),
        item(BRATON, "Braton", Category::Weapon, 1, true),
    ];
    let session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(rows))
            .with_catalog(catalog()),
    );

    let slices = session.snapshot().slices;

    let mastery = &slices.mastery;
    assert!(mastery.available);
    assert_eq!(
        ids(&mastery.items),
        [EXCALIBUR, SKANA, FURIS],
        "never held, held but unranked, never held; sorted by id"
    );
    assert!(mastery.items.iter().all(|item| !item.mastered));
    assert_eq!(
        by_id(&mastery.items, SKANA).quantity,
        1,
        "a held item keeps its quantity"
    );
    assert_eq!(by_id(&mastery.items, EXCALIBUR).quantity, 0);
    assert_eq!(by_id(&mastery.items, FURIS).platinum, None);
    assert_eq!(
        by_id(&mastery.items, EXCALIBUR).category,
        Some(Category::Frame)
    );
    assert_eq!(
        mastery.totals.to_vec(),
        vec![
            total(Category::Frame, 0, 1),
            total(Category::Weapon, 2, 4),
            total(Category::Companion, 0, 0),
            total(Category::Vehicle, 0, 0),
        ],
        "Braton and the sold Lato are mastered; totals are the catalogue's masterable set"
    );

    assert_eq!(
        ids(&slices.collection.rows),
        [BRATON, LATO, SERRATION, SKANA],
        "the collection is the store alone, in name order: no catalogue rows"
    );
    assert_eq!(slices.collection.total_entries, 4);
}

#[test]
fn a_sold_unmastered_item_is_still_on_the_checklist_once() {
    let session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(vec![item(
                SKANA,
                "Skana",
                Category::Weapon,
                0,
                false,
            )]))
            .with_catalog(catalog()),
    );

    let mastery = Arc::clone(&session.snapshot().slices.mastery);

    assert_eq!(ids(&mastery.items), [EXCALIBUR, SKANA, FURIS, LATO, BRATON]);
    assert_eq!(by_id(&mastery.items, SKANA).quantity, 0);
    assert_eq!(
        mastery.totals[1],
        total(Category::Weapon, 0, 4),
        "four weapons in the catalogue, Skana among them exactly once"
    );
}

#[test]
fn a_ranked_row_resolves_through_its_catalogue_path() {
    let session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(vec![item(
                &format!("{BRATON}#0"),
                "Braton",
                Category::Weapon,
                1,
                true,
            )]))
            .with_catalog(catalog()),
    );

    let mastery = Arc::clone(&session.snapshot().slices.mastery);

    assert_eq!(ids(&mastery.items), [EXCALIBUR, SKANA, FURIS, LATO]);
    assert_eq!(mastery.totals[1], total(Category::Weapon, 1, 4));
}

#[test]
fn the_checklist_is_unavailable_before_an_inventory_has_been_read() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_catalog(catalog()),
    );

    let mastery = Arc::clone(&session.snapshot().slices.mastery);
    assert!(!mastery.available);
    assert!(mastery.items.is_empty());
    assert!(mastery.totals.is_empty());

    session
        .fake
        .set_game_read(vec![item(BRATON, "Braton", Category::Weapon, 1, true)].into());
    assert_eq!(session.refresh(), Outcome::Done);

    let mastery = Arc::clone(&session.snapshot().slices.mastery);
    assert!(mastery.available, "a read makes the checklist available");
    assert_eq!(ids(&mastery.items), [EXCALIBUR, SKANA, FURIS, LATO]);
}

#[test]
fn the_checklist_is_unavailable_without_inventory_access() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Overlay))
            .with_saved_read(saved(vec![item(
                BRATON,
                "Braton",
                Category::Weapon,
                1,
                true,
            )]))
            .with_catalog(catalog()),
    );

    let slices = session.snapshot().slices;
    assert!(!slices.mastery.available);
    assert!(slices.mastery.items.is_empty());
    assert!(slices.mastery.totals.is_empty());
    assert_eq!(ids(&slices.collection.rows), [BRATON]);

    session.set_mode(AccessMode::Full);
    assert!(session.snapshot().slices.mastery.available);

    session.set_mode(AccessMode::Overlay);
    let slices = session.snapshot().slices;
    assert!(
        !slices.mastery.available,
        "a downgrade withdraws the checklist"
    );
    assert_eq!(ids(&slices.collection.rows), [BRATON]);
}

#[test]
fn a_read_can_bring_the_catalogue() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(vec![item(
                SKANA,
                "Skana",
                Category::Weapon,
                1,
                false,
            )])),
    );
    assert!(!session.snapshot().slices.mastery.available);

    session.fake.set_game_read(InventoryRead {
        catalog: Some(CatalogRead {
            index: Some(catalog()),
            source: CatalogLoadSource::Network,
            fetched_unix: 100,
            coverage: None,
        }),
        ..saved(vec![item(SKANA, "Skana", Category::Weapon, 1, false)])
    });
    assert_eq!(session.refresh(), Outcome::Done);

    let mastery = Arc::clone(&session.snapshot().slices.mastery);
    assert!(mastery.available);
    assert_eq!(ids(&mastery.items), [EXCALIBUR, SKANA, FURIS, LATO, BRATON]);
}

// ---- mastery_marks -----------------------------------------------------------------------

fn mastered_guandao() -> CollectionRow {
    item(GUANDAO, "Guandao Prime", Category::Weapon, 0, true)
}

fn guandao_acquisition() -> InventoryRead {
    let snapshot = InventorySnapshot::coherent(vec![
        InventoryEntry::new(
            CatalogItem::new(
                ItemId::new(GUANDAO).expect("id"),
                "Guandao Prime",
                Category::Weapon,
            )
            .expect("item"),
            0,
        )
        .with_mastered(true),
    ])
    .expect("snapshot");
    let result = AcquisitionResult::new(snapshot, AcquisitionHealth::successful())
        .expect("result")
        .with_mastery_facts(MasteryFacts::default());
    InventoryRead::from_acquisition(&result, SnapshotMeta::fake("live").expect("meta"), None)
}

fn evidence(session: &Session) -> MasteryEvidence {
    session.snapshot().slices.mastery.marks.evidence()
}

#[test]
fn a_runtime_without_a_catalogue_marks_nothing() {
    let session =
        Session::start(FakeBackend::new().with_saved_read(saved(vec![mastered_guandao()])));

    let marks = session.snapshot().slices.mastery.marks.clone();

    assert_eq!(marks.reward_mark("Guandao Prime Blade"), None);
}

#[test]
fn a_saved_collection_is_saved_evidence_and_live_facts_upgrade_it() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(vec![mastered_guandao()]))
            .with_catalog(guandao_catalog()),
    );
    let marks = session.snapshot().slices.mastery.marks.clone();
    assert_eq!(marks.evidence(), MasteryEvidence::Saved);
    assert_eq!(
        marks.reward_mark("Guandao Prime Blade"),
        Some(MasteryMark::Mastered)
    );

    session.fake.set_game_read(guandao_acquisition());
    assert_eq!(session.refresh(), Outcome::Done);
    assert_eq!(evidence(&session), MasteryEvidence::Live);

    // The facts retire with inventory access.
    session.set_mode(AccessMode::Overlay);
    assert_eq!(evidence(&session), MasteryEvidence::Saved);
}

#[test]
fn a_failed_refresh_keeps_the_last_good_facts() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(vec![mastered_guandao()]))
            .with_catalog(guandao_catalog()),
    );
    session.fake.set_game_read(guandao_acquisition());
    assert_eq!(session.refresh(), Outcome::Done);

    session.fake.fail_inventory(Some(
        AcquisitionFailure::for_test(AcquisitionError::InventoryRequestFailed).into(),
    ));
    assert!(matches!(session.refresh(), Outcome::Failed(_)));

    assert_eq!(evidence(&session), MasteryEvidence::Saved);
}

#[test]
fn an_empty_collection_has_no_evidence() {
    let session = Session::start(FakeBackend::new().with_catalog(guandao_catalog()));

    assert_eq!(evidence(&session), MasteryEvidence::None);
}

// ---- acquisition_refresh -----------------------------------------------------------------

fn snapshot_rows(id: &str) -> Vec<CollectionRow> {
    vec![item(id, id, Category::Weapon, 1, false)]
}

fn meta_at(unix: i64) -> SnapshotMeta {
    SnapshotMeta::new(
        SnapshotInstant::from_unix_seconds(unix).expect("instant"),
        "build".into(),
        "warframe-memory".into(),
    )
    .expect("meta")
}

fn live_read(id: &str, catalog: Option<CatalogRead>) -> InventoryRead {
    let snapshot = InventorySnapshot::coherent(vec![InventoryEntry::new(
        CatalogItem::new(ItemId::new(id).expect("id"), id, Category::Weapon).expect("item"),
        1,
    )])
    .expect("snapshot");
    let result = AcquisitionResult::new(snapshot, AcquisitionHealth::successful()).expect("result");
    InventoryRead::from_acquisition(&result, meta_at(1_000_000_123), catalog)
}

fn prior_session() -> Session {
    Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(snapshot_rows("prior"))),
    )
}

fn network_catalog(fetched_unix: u64) -> Option<CatalogRead> {
    Some(CatalogRead {
        index: None,
        source: CatalogLoadSource::Network,
        fetched_unix,
        coverage: None,
    })
}

#[test]
fn failed_refresh_preserves_the_prior_persisted_snapshot_and_records_stage_health() {
    let mut session = prior_session();
    let failure = AcquisitionFailure::for_test(AcquisitionError::AuthorizationNotFound);
    session.fake.fail_inventory(Some(failure.into()));

    let outcome = session.refresh();

    assert!(matches!(
        outcome,
        Outcome::Failed(IntentError::Backend(BackendError::Acquisition(_)))
    ));
    let slices = session.snapshot().slices;
    assert_eq!(ids(&slices.collection.rows), ["prior"]);
    assert_eq!(
        slices.collection.snapshot,
        Some(SnapshotMeta::fake("synced").expect("meta"))
    );
    assert_eq!(slices.health.game_reader.state, HealthState::Degraded);
    assert!(slices.health.game_reader.message.contains("authorization"));
    assert_eq!(slices.health.acquisition_stages.len(), 1);
    assert!(!slices.health.game_reader.message.contains("accountId"));
    assert!(matches!(
        outcome,
        Outcome::Failed(error) if !error.to_string().contains("accountId")
    ));
}

#[test]
fn successful_refresh_atomically_replaces_snapshot_and_reports_catalog_freshness() {
    let mut session = prior_session();
    session.fake.set_game_read(live_read(
        "new",
        Some(CatalogRead {
            index: None,
            source: CatalogLoadSource::StaleCache,
            fetched_unix: 123,
            coverage: None,
        }),
    ));

    assert_eq!(session.refresh(), Outcome::Done);

    let slices = session.snapshot().slices;
    assert_eq!(ids(&slices.collection.rows), ["new"]);
    assert_eq!(slices.collection.snapshot, Some(meta_at(1_000_000_123)));
    assert_eq!(slices.health.game_reader.state, HealthState::Ready);
    assert_eq!(slices.health.catalog.state, HealthState::Degraded);
    assert!(slices.health.catalog.message.contains("cached"));
    assert_eq!(slices.health.catalog.last_success, Some(123));
    assert_eq!(slices.health.acquisition_stages.len(), 5);
    assert!(
        slices
            .health
            .acquisition_stages
            .iter()
            .all(|stage| stage.state == HealthState::Ready)
    );
}

#[test]
fn a_failed_game_discovery_keeps_the_last_success_and_the_collection() {
    let mut session = prior_session();
    session
        .fake
        .set_game_read(live_read("owned", network_catalog(100)));
    assert_eq!(session.refresh(), Outcome::Done);

    session.fake.fail_inventory(Some(
        AcquisitionFailure::from_error(AcquisitionError::GameNotRunning).into(),
    ));
    assert!(matches!(session.refresh(), Outcome::Failed(_)));

    let slices = session.snapshot().slices;
    assert_eq!(ids(&slices.collection.rows), ["owned"]);
    assert_eq!(slices.health.game_reader.state, HealthState::Idle);
    assert_eq!(slices.health.game_reader.last_success, Some(1000000123));
}

#[test]
fn a_transient_game_discovery_stage_clears_once_the_process_reconnects() {
    let mut session = Session::start(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    session.fake.fail_inventory(Some(
        AcquisitionFailure::for_test(AcquisitionError::GameNotRunning).into(),
    ));
    assert!(matches!(session.refresh(), Outcome::Failed(_)));
    assert_eq!(session.snapshot().slices.health.acquisition_stages.len(), 1);

    session.observe(Observation::GameProcess { running: true });
    session.settle();

    assert!(
        session
            .snapshot()
            .slices
            .health
            .acquisition_stages
            .is_empty(),
        "a stale 'game not found' stage from before the process was seen again must not linger"
    );
}

#[test]
fn game_exit_and_replacement_clear_session_reader_failure() {
    for observation in [
        Observation::GameProcess { running: false },
        Observation::GameReplaced,
    ] {
        let mut session = prior_session();
        session.observe(Observation::GameProcess { running: true });
        session.settle();
        session.fake.fail_inventory(Some(
            AcquisitionFailure::for_test(AcquisitionError::AuthorizationNotFound).into(),
        ));
        assert!(matches!(session.refresh(), Outcome::Failed(_)));
        assert_eq!(
            session.snapshot().slices.health.game_reader.state,
            HealthState::Degraded
        );

        session.observe(observation);
        session.settle();
        let slices = session.snapshot().slices;
        assert_eq!(slices.health.game_reader.state, HealthState::Idle);
        assert!(slices.health.acquisition_stages.is_empty());
        assert_eq!(ids(&slices.collection.rows), ["prior"]);
    }
}

#[test]
fn game_exit_preserves_a_persistent_inventory_save_failure() {
    let mut session = prior_session();
    session.observe(Observation::GameProcess { running: true });
    session.settle();
    let mut read = live_read("owned", None);
    read.account_save_failed = true;
    session.fake.set_game_read(read);
    assert_eq!(session.refresh(), Outcome::Done);
    let before = session.snapshot().slices.health.game_reader.clone();
    assert_eq!(before.state, HealthState::Degraded);

    session.observe(Observation::GameProcess { running: false });
    session.settle();
    assert_eq!(session.snapshot().slices.health.game_reader, before);
}

#[test]
fn a_read_finishing_after_game_exit_cannot_restore_session_health() {
    let mut session = prior_session();
    session.observe(Observation::GameProcess { running: true });
    session.settle();
    session.fake.fail_inventory(Some(
        AcquisitionFailure::for_test(AcquisitionError::AuthorizationNotFound).into(),
    ));
    session.fake.hold_inventory(true);
    session.observe(Observation::InventorySynced);
    wait_until("the read", || session.fake.inventory_running() == 1);
    session.observe(Observation::GameProcess { running: false });
    session.settle();
    session.fake.hold_inventory(false);
    wait_until("the stale read to finish", || {
        session.fake.inventory_running() == 0
    });
    session.settle();
    let slices = session.snapshot().slices;
    assert_eq!(slices.health.game_reader.state, HealthState::Idle);
    assert!(slices.health.acquisition_stages.is_empty());
    assert_eq!(ids(&slices.collection.rows), ["prior"]);
}

#[test]
fn a_logged_inventory_sync_reads_the_inventory_once_in_full_mode() {
    let mut session = prior_session();
    session.fake.set_game_read(live_read("synced", None));
    session.fake.hold_inventory(true);

    session.observe(Observation::InventorySynced);
    wait_until("the read", || session.fake.inventory_running() == 1);
    session.observe(Observation::InventorySynced);
    session.settle();
    assert_eq!(
        session.fake.inventory_running(),
        1,
        "a sync logged while a read runs joins it"
    );

    session.fake.hold_inventory(false);
    wait_until("the read to land", || {
        ids(&session.snapshot().slices.collection.rows) == ["synced"]
    });
}

#[test]
fn a_logged_inventory_sync_reads_nothing_outside_full_mode() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Overlay))
            .with_saved_read(saved(snapshot_rows("prior"))),
    );
    session.fake.set_game_read(live_read("synced", None));

    session.observe(Observation::InventorySynced);
    session.settle();

    assert_eq!(session.fake.inventory_running(), 0);
    assert_eq!(ids(&session.snapshot().slices.collection.rows), ["prior"]);
}

#[test]
fn an_unrelated_stage_failure_survives_the_process_reconnecting() {
    let mut session = Session::start(FakeBackend::new().with_setup(setup(AccessMode::Full)));
    session.fake.fail_inventory(Some(
        AcquisitionFailure::for_test(AcquisitionError::AuthorizationNotFound).into(),
    ));
    assert!(matches!(session.refresh(), Outcome::Failed(_)));

    session.observe(Observation::GameProcess { running: true });
    session.settle();

    assert_eq!(
        session.snapshot().slices.health.acquisition_stages.len(),
        1,
        "authorization was never found for reasons unrelated to the process reappearing"
    );
}

#[test]
fn catalog_failure_is_published_without_replacing_collection() {
    let mut session = prior_session();
    session.fake.fail_inventory(Some(BackendError::Catalog(
        "No valid WFCD catalog is available".into(),
    )));

    assert!(matches!(session.refresh(), Outcome::Failed(_)));

    let slices = session.snapshot().slices;
    assert_eq!(ids(&slices.collection.rows), ["prior"]);
    assert_eq!(slices.health.catalog.state, HealthState::Failed);
}

#[test]
fn catalog_without_a_load_keeps_the_prior_fetch_stamp() {
    let mut session = prior_session();
    session
        .fake
        .set_game_read(live_read("prior", network_catalog(100)));
    assert_eq!(session.refresh(), Outcome::Done);
    let health = session.snapshot().slices.health;
    assert_eq!(health.catalog.last_success, Some(100));
    assert_eq!(health.catalog.state, HealthState::Ready);

    session.fake.set_game_read(live_read("prior", None));
    assert_eq!(session.refresh(), Outcome::Done);

    let health = session.snapshot().slices.health;
    assert_eq!(health.catalog.state, HealthState::Degraded);
    assert!(
        health.catalog.message.contains("unavailable"),
        "no catalogue load reads as unavailable"
    );
    assert_eq!(
        health.catalog.last_success,
        Some(100),
        "a refresh with no catalogue keeps the last fetched stamp"
    );
}

// ---- vertical_slice ----------------------------------------------------------------------

#[test]
fn a_fresh_runtime_starts_empty_and_reports_honest_health() {
    let session = Session::start(FakeBackend::new().with_setup(setup(AccessMode::Full)));

    let slices = session.snapshot().slices;

    assert_eq!(slices.collection.total_entries, 0);
    assert!(slices.collection.rows.is_empty());
    assert_eq!(slices.collection.snapshot, None);
    assert_eq!(slices.health.database.state, HealthState::Ready);
    assert_eq!(slices.health.game_reader.state, HealthState::Idle);
    assert_eq!(slices.health.capture.state, HealthState::Idle);
    assert_eq!(slices.health.catalog.state, HealthState::Idle);
    assert_eq!(slices.health.market.state, HealthState::Idle);
    assert_eq!(slices.health.log_monitor.state, HealthState::Idle);
}

#[test]
fn a_companion_runtime_reports_prohibited_rows_as_off() {
    let mut session = Session::start(FakeBackend::new());

    let health = session.snapshot().slices.health;

    assert_eq!(health.game_reader.state, HealthState::Off);
    assert_eq!(health.capture.state, HealthState::Off);
    assert_eq!(health.rewards.state, HealthState::Off);
    assert_eq!(health.kiosk.state, HealthState::Off);
    assert_eq!(health.log_monitor.state, HealthState::Off);
    assert_eq!(health.catalog.state, HealthState::Idle);
    session.settle();
}

#[test]
fn a_failing_store_reads_as_a_degraded_database() {
    struct Broken;
    impl InventoryBackend for Broken {
        fn load_saved(&self) -> Result<InventoryRead, BackendError> {
            Err(BackendError::Store("unreadable".into()))
        }
        fn acquire_inventory(&self, _: &CancelToken) -> Result<InventoryRead, BackendError> {
            Ok(InventoryRead::default())
        }
    }
    let session = Session::with_backends(Arc::new(FakeBackend::new()), |backends| Backends {
        inventory: Arc::new(Broken),
        ..backends
    });

    let health = session.snapshot().slices.health;

    assert_eq!(health.database.state, HealthState::Degraded);
    assert!(health.database.message.contains("unreadable"));
}

#[test]
fn saved_rows_and_their_freshness_reach_the_collection_slice_at_startup() {
    let meta = SnapshotMeta::new(
        SnapshotInstant::parse_rfc_3339("2026-07-25T08:09:10Z").expect("instant"),
        "build-42".into(),
        "warframe-memory".into(),
    )
    .expect("meta");
    let session = Session::start(FakeBackend::new().with_saved_read(InventoryRead {
        meta: Some(meta.clone()),
        ..InventoryRead::from(vec![item(
            "/Lotus/Types/Items/MiscItems/Alertium",
            "Alertium",
            Category::Resource,
            7,
            false,
        )])
    }));

    let collection = Arc::clone(&session.snapshot().slices.collection);

    assert_eq!(collection.total_entries, 1);
    assert_eq!(collection.rows[0].quantity, 7);
    let snapshot = collection.snapshot.as_ref().expect("freshness");
    assert_eq!(snapshot, &meta);
    assert_eq!(snapshot.observed_at().unix_seconds(), 1_784_966_950);
    assert_eq!(snapshot.game_build(), "build-42");
    assert_eq!(snapshot.source(), "warframe-memory");
}

#[test]
fn a_discovered_game_process_is_reported_before_the_inventory_refresh_finishes() {
    let mut session = Session::start(FakeBackend::new().with_setup(setup(AccessMode::Full)));

    session.observe(Observation::GameProcess { running: true });
    session.settle();

    let reader = session.snapshot().slices.health.game_reader.clone();
    assert_eq!(reader.state, HealthState::Ready);
    assert_eq!(reader.message, "Warframe process connected");
}

#[test]
fn a_second_snapshot_authoritatively_replaces_the_collection() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(vec![
                item("braton", "Braton", Category::Weapon, 3, true),
                item("rhino", "Rhino", Category::Frame, 1, true),
            ])),
    );
    session
        .fake
        .set_game_read(vec![item("braton", "Braton", Category::Weapon, 1, false)].into());

    assert_eq!(session.refresh(), Outcome::Done);

    let collection = Arc::clone(&session.snapshot().slices.collection);
    assert_eq!(collection.total_entries, 1);
    assert_eq!(collection.rows[0].id, "braton");
    assert_eq!(collection.rows[0].quantity, 1);
}

#[test]
fn a_live_snapshot_replaces_the_reader_health_metadata() {
    let mut session = Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(snapshot_rows("saved"))),
    );
    session.fake.set_game_read(InventoryRead {
        meta: Some(
            SnapshotMeta::new(
                SnapshotInstant::parse_rfc_3339("2026-07-24T09:30:00Z").expect("instant"),
                "live-build".into(),
                "game-log".into(),
            )
            .expect("meta"),
        ),
        ..snapshot_rows("braton").into()
    });

    assert_eq!(session.refresh(), Outcome::Done);

    let reader = session.snapshot().slices.health.game_reader.clone();
    assert_eq!(reader.state, HealthState::Ready);
    assert_eq!(reader.last_success, Some(1784885400));
    assert!(reader.message.contains("game-log"));
    assert!(!reader.message.contains("fake"));
}

#[test]
fn the_category_reaches_the_collection_slice() {
    let session = Session::start(FakeBackend::new().with_saved_read(saved(vec![item(
        "bad-baby",
        "Bad Baby",
        Category::Vehicle,
        1,
        false,
    )])));

    let collection = Arc::clone(&session.snapshot().slices.collection);

    assert_eq!(collection.rows[0].category, Some(Category::Vehicle));
}

// ---- ordering ----------------------------------------------------------------------------
#[test]
fn done_is_never_seen_before_the_mastery_it_implies() {
    let mut session = mastery_ready_session();
    let rounds: usize = 20;
    for round in 0..rounds {
        // Skana's mastery flips each round, so every refresh changes the checklist.
        let mastered = round % 2 == 0;
        session.fake.set_game_read(saved(vec![
            item(BRATON, "Braton", Category::Weapon, 1, true),
            item(SKANA, "Skana", Category::Weapon, 1, mastered),
        ]));
        let mut mastery = Arc::clone(&session.snapshot().slices.mastery);
        // Drain what is pending so the loop below only sees this round.
        while session.wakes.try_recv().is_ok() {
            let changes = session.subscription.changes();
            session.outcomes.extend(changes.outcomes);
            mastery = changes.mastery.unwrap_or(mastery);
        }
        let id = session.runtime.dispatch(CollectionIntent::RefreshInventory);
        let done = loop {
            session.wakes.recv_timeout(WAIT).expect("no wake-up");
            let changes = session.subscription.changes();
            if let Some(received) = changes.mastery {
                mastery = received;
            }
            let outcomes = changes.outcomes;
            let done = outcomes
                .iter()
                .any(|(i, o)| *i == id && *o == Outcome::Done);
            session.outcomes.extend(outcomes);
            if done {
                break true;
            }
        };
        assert!(done);
        let listed = mastery.items.iter().any(|row| row.id == SKANA);
        assert_eq!(
            listed, !mastered,
            "round {round}: Done arrived before the mastery slice it implies"
        );
    }
}

#[test]
fn collection_and_mastery_advance_together_on_every_wake_up() {
    use std::sync::{OnceLock, Weak};

    let mut session = mastery_ready_session();
    session.settle();
    let mut prev_rows = Arc::clone(&session.snapshot().slices.collection.rows);
    let mut prev_mastery_epoch = session.snapshot().epoch(SliceId::Mastery);

    let (wake_tx, wake_rx) = mpsc::channel();
    let slot: Arc<OnceLock<Weak<Subscription>>> = Arc::new(OnceLock::new());
    let slot_cb = Arc::clone(&slot);
    let runtime_cb = session.runtime.clone();
    let subscription = Arc::new(session.runtime.subscribe(move || {
        if let Some(sub) = slot_cb.get().and_then(Weak::upgrade) {
            let changes = sub.changes();
            let snapshot = runtime_cb.snapshot();
            let _ = wake_tx.send((changes, snapshot));
        }
    }));
    slot.set(Arc::downgrade(&subscription)).expect("slot empty");
    let _ = subscription.changes();

    session.fake.set_game_read(saved(vec![
        item(BRATON, "Braton", Category::Weapon, 1, true),
        item(SKANA, "Skana", Category::Weapon, 1, true),
    ]));
    assert_eq!(session.refresh(), Outcome::Done);

    let pulls: Vec<_> = wake_rx.try_iter().collect();
    assert!(!pulls.is_empty(), "expected at least one wake-up");
    let mut saw_row_change = false;

    for (index, (changes, snapshot)) in pulls.iter().enumerate() {
        let skana_mastered = snapshot
            .slices
            .collection
            .rows
            .iter()
            .find(|row| row.id == SKANA)
            .is_some_and(|row| row.mastered);
        let skana_on_checklist = snapshot
            .slices
            .mastery
            .items
            .iter()
            .any(|row| row.id == SKANA);
        assert_eq!(
            skana_on_checklist, !skana_mastered,
            "wake-up {index}: mastery slice out of sync with collection rows"
        );
        if let Some(collection) = &changes.collection {
            if collection.rows != prev_rows {
                saw_row_change = true;
                assert!(
                    changes.mastery.is_some(),
                    "wake-up {index}: collection rows updated without mastery in the same pull"
                );
                assert!(
                    snapshot.epoch(SliceId::Mastery) > prev_mastery_epoch,
                    "wake-up {index}: collection rows changed before mastery epoch advanced"
                );
            }
            prev_rows = Arc::clone(&collection.rows);
        }
        prev_mastery_epoch = snapshot.epoch(SliceId::Mastery);
    }
    assert!(
        saw_row_change,
        "expected a wake-up with new collection rows"
    );
}

// ---- epochs ------------------------------------------------------------------------------

fn mastery_ready_session() -> Session {
    Session::start(
        FakeBackend::new()
            .with_setup(setup(AccessMode::Full))
            .with_saved_read(saved(vec![
                item(BRATON, "Braton", Category::Weapon, 1, true),
                item(SKANA, "Skana", Category::Weapon, 1, false),
            ]))
            .with_catalog(catalog()),
    )
}

#[test]
fn a_health_only_change_leaves_the_mastery_and_collection_epochs_unchanged() {
    let mut session = mastery_ready_session();
    session.settle();
    let before = session.epochs();

    session.observe(Observation::GameProcess { running: true });
    session.settle();

    let after = session.epochs();
    assert!(epoch_of(after, SliceId::Health) > epoch_of(before, SliceId::Health));
    for id in SliceId::ALL {
        if id != SliceId::Health {
            assert_eq!(epoch_of(after, id), epoch_of(before, id), "{id:?} moved");
        }
    }
}

#[test]
fn a_preference_change_leaves_the_mastery_and_collection_epochs_unchanged() {
    let mut session = mastery_ready_session();
    session.settle();
    let before = session.epochs();

    assert_eq!(
        session.run(AccessIntent::SetMasteryMarks(true)),
        Outcome::Done
    );

    let after = session.epochs();
    assert!(epoch_of(after, SliceId::Setup) > epoch_of(before, SliceId::Setup));
    assert_eq!(
        epoch_of(after, SliceId::Mastery),
        epoch_of(before, SliceId::Mastery)
    );
    assert_eq!(
        epoch_of(after, SliceId::Collection),
        epoch_of(before, SliceId::Collection)
    );
}

#[test]
fn a_read_that_changes_nothing_mastery_depends_on_leaves_its_epoch_unchanged() {
    let mut session = mastery_ready_session();
    let same = vec![
        item(BRATON, "Braton", Category::Weapon, 1, true),
        item(SKANA, "Skana", Category::Weapon, 1, false),
    ];
    session.fake.set_game_read(saved(same.clone()));
    assert_eq!(session.refresh(), Outcome::Done);
    let before = session.epochs();

    session.fake.set_game_read(saved(same));
    assert_eq!(session.refresh(), Outcome::Done);

    let after = session.epochs();
    assert_eq!(
        epoch_of(after, SliceId::Mastery),
        epoch_of(before, SliceId::Mastery),
        "identical rows republished the mastery slice"
    );
}

#[test]
fn a_read_that_changes_the_rows_moves_the_mastery_epoch() {
    let mut session = mastery_ready_session();
    let before = session.epochs();
    session.fake.set_game_read(saved(vec![
        item(BRATON, "Braton", Category::Weapon, 1, true),
        item(SKANA, "Skana", Category::Weapon, 1, true),
    ]));

    assert_eq!(session.refresh(), Outcome::Done);

    let after = session.epochs();
    assert!(epoch_of(after, SliceId::Mastery) > epoch_of(before, SliceId::Mastery));
    let mastery = Arc::clone(&session.snapshot().slices.mastery);
    assert_eq!(ids(&mastery.items), [EXCALIBUR, FURIS, LATO]);
}

#[test]
fn a_downgrade_republishes_mastery_once() {
    let mut session = mastery_ready_session();
    session.settle();
    let before = session.epochs();

    session.set_mode(AccessMode::Overlay);

    let after = session.epochs();
    assert_eq!(
        epoch_of(after, SliceId::Mastery),
        epoch_of(before, SliceId::Mastery) + 1
    );
}
