use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use warframe_domain::{
    CatalogItem, Category, Collection, InventoryEntry, InventorySnapshot, ItemId, MasteryMark,
    SetPart,
};

fn item(id: &str, name: &str) -> CatalogItem {
    CatalogItem::new(ItemId::new(id).unwrap(), name, Category::Weapon).unwrap()
}

fn assert_serializable<T: Serialize + DeserializeOwned>() {}

#[test]
fn catalog_contract_validates_identifiers_and_names() {
    assert!(ItemId::new("").is_err());
    assert!(ItemId::new("   ").is_err());
    assert!(CatalogItem::new(ItemId::new("lex").unwrap(), "\t", Category::Weapon).is_err());

    let id = ItemId::new("lex").unwrap();
    assert_eq!(id.as_str(), "lex");
    assert_eq!(id.to_string(), "lex");
    assert_serializable::<ItemId>();
    assert_serializable::<Category>();
}

#[test]
fn coherent_snapshot_replacement_removes_absent_entries_and_reduces_quantity() {
    let lex = item("lex", "Lex");
    let forma = item("forma", "Forma");
    let lex_id = lex.id.clone();
    let forma_id = forma.id.clone();
    let mut collection = Collection::default();

    collection.replace(
        InventorySnapshot::coherent(vec![
            InventoryEntry::new(lex, 3).with_mastered(true),
            InventoryEntry::new(forma.clone(), 4),
        ])
        .unwrap(),
    );
    collection.replace(InventorySnapshot::coherent(vec![InventoryEntry::new(forma, 1)]).unwrap());

    assert_eq!(collection.quantity(&lex_id), 0);
    assert_eq!(collection.quantity(&forma_id), 1);
    assert_eq!(collection.entries().count(), 1);
}

#[test]
fn coherent_snapshot_rejects_duplicate_item_ids() {
    let first = item("lex", "Lex");
    let duplicate = item("lex", "Lex Blueprint");

    assert!(
        InventorySnapshot::coherent(vec![
            InventoryEntry::new(first, 1),
            InventoryEntry::new(duplicate, 2),
        ])
        .is_err()
    );
}

#[test]
fn category_wire_shape_is_stable_snake_case() {
    let cases = [
        (Category::Frame, "frame"),
        (Category::Weapon, "weapon"),
        (Category::Companion, "companion"),
        (Category::PrimePart, "prime_part"),
        (Category::Relic, "relic"),
        (Category::Resource, "resource"),
        (Category::Blueprint, "blueprint"),
        (Category::Vehicle, "vehicle"),
        (Category::Mod, "mod"),
        (Category::Arcane, "arcane"),
    ];

    for (category, wire) in cases {
        assert_eq!(serde_json::to_value(category).unwrap(), json!(wire));
        assert_eq!(
            serde_json::from_value::<Category>(json!(wire)).unwrap(),
            category
        );
    }
}

#[test]
fn valid_domain_values_round_trip_through_json() {
    let id = ItemId::new("lex").unwrap();
    let catalog_item = item("lex", "Lex");
    let snapshot = InventorySnapshot::coherent(vec![
        InventoryEntry::new(catalog_item.clone(), 2).with_mastered(true),
    ])
    .unwrap();
    let id_wire = serde_json::to_value(&id).unwrap();
    let item_wire = serde_json::to_value(&catalog_item).unwrap();
    let snapshot_wire = serde_json::to_value(&snapshot).unwrap();

    assert_eq!(id_wire, json!("lex"));
    assert_eq!(
        item_wire,
        json!({"id": "lex", "name": "Lex", "category": "weapon"})
    );
    assert_eq!(
        snapshot_wire,
        json!({
            "entries": [{
                "item": {"id": "lex", "name": "Lex", "category": "weapon"},
                "quantity": 2,
                "mastered": true
            }]
        })
    );
    let id_round_trip: ItemId = serde_json::from_value(id_wire).unwrap();
    let item_round_trip: CatalogItem = serde_json::from_value(item_wire).unwrap();
    let snapshot_round_trip: InventorySnapshot = serde_json::from_value(snapshot_wire).unwrap();

    assert_eq!(id_round_trip, id);
    assert_eq!(item_round_trip, catalog_item);
    assert_eq!(snapshot_round_trip, snapshot);
}

#[test]
fn deserialization_rejects_invalid_catalog_values() {
    assert!(serde_json::from_value::<ItemId>(json!("  ")).is_err());
    assert!(
        serde_json::from_value::<CatalogItem>(json!({
            "id": "lex",
            "name": "\t",
            "category": "weapon"
        }))
        .is_err()
    );
}

#[test]
fn deserialization_rejects_duplicate_snapshot_entries() {
    let entry = json!({
        "item": {"id": "lex", "name": "Lex", "category": "weapon"},
        "quantity": 1,
        "mastered": false
    });
    assert!(
        serde_json::from_value::<InventorySnapshot>(json!({
            "entries": [entry.clone(), entry]
        }))
        .is_err()
    );
}

#[test]
fn collection_json_round_trips_with_deterministic_item_id_keys() {
    let lex = item("lex", "Lex");
    let mut collection = Collection::default();
    collection.replace(
        InventorySnapshot::coherent(vec![InventoryEntry::new(lex, 2).with_mastered(true)]).unwrap(),
    );

    let wire = serde_json::to_value(&collection).unwrap();
    assert_eq!(
        wire,
        json!({
            "entries": {
                "lex": {
                    "item": {"id": "lex", "name": "Lex", "category": "weapon"},
                    "quantity": 2,
                    "mastered": true
                }
            }
        })
    );

    let round_trip: Collection = serde_json::from_value(wire).unwrap();
    assert_eq!(round_trip.quantity(&ItemId::new("lex").unwrap()), 2);
}

#[test]
fn collection_deserialization_rejects_mismatched_map_and_item_ids() {
    assert!(
        serde_json::from_value::<Collection>(json!({
            "entries": {
                "lex_prime": {
                    "item": {"id": "lex", "name": "Lex", "category": "weapon"},
                    "quantity": 1,
                    "mastered": false
                }
            }
        }))
        .is_err()
    );
}

#[test]
fn collection_deserialization_rejects_duplicate_logical_item_ids() {
    assert!(
        serde_json::from_value::<Collection>(json!({
            "entries": {
                "lex": {
                    "item": {"id": "lex", "name": "Lex", "category": "weapon"},
                    "quantity": 1,
                    "mastered": false
                },
                "lex_alias": {
                    "item": {"id": "lex", "name": "Lex", "category": "weapon"},
                    "quantity": 2,
                    "mastered": true
                }
            }
        }))
        .is_err()
    );
}

#[test]
fn mastery_marks_serialize_with_a_state_tag() {
    let mark = MasteryMark::Unmastered {
        subject: None,
        parts: vec![SetPart {
            name: "Blade".into(),
            image: Some("GenericWeaponPrimeBlade.png".into()),
            uses: 2,
            held: 1,
            this: true,
        }],
        missing: true,
        completes: true,
    };
    let json = serde_json::to_value(&mark).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"state": "unmastered", "subject": null, "parts": [{"name": "Blade",
          "image": "GenericWeaponPrimeBlade.png", "uses": 2, "held": 1, "this": true}],
          "missing": true, "completes": true})
    );
    assert_eq!(serde_json::from_value::<MasteryMark>(json).unwrap(), mark);
    assert_eq!(
        serde_json::to_value(MasteryMark::Built {
            rank: 14,
            max_rank: 30
        })
        .unwrap(),
        serde_json::json!({"state": "built", "rank": 14, "max_rank": 30})
    );
    assert_eq!(
        serde_json::to_value(MasteryMark::InFoundry).unwrap(),
        serde_json::json!({"state": "in_foundry"})
    );
}

/// The Unequipped filter shows every copy of a row read `Some(0)` as free to sell, so an entry from
/// before the app counted (`None`) must not come back from the wire as zero.
#[test]
fn a_known_zero_in_use_stays_distinct_from_unknown() {
    let unknown = InventoryEntry::new(item("lex", "Lex"), 2);
    let none_in_use = unknown.clone().with_equipped(Some(0));

    let wire = serde_json::to_value(&none_in_use).unwrap();
    assert_eq!(wire["equipped"], json!(0));
    assert_eq!(
        serde_json::from_value::<InventoryEntry>(wire)
            .unwrap()
            .equipped,
        Some(0)
    );

    let wire = serde_json::to_value(&unknown).unwrap();
    assert!(wire.get("equipped").is_none());
    assert_eq!(
        serde_json::from_value::<InventoryEntry>(wire)
            .unwrap()
            .equipped,
        None
    );
}
