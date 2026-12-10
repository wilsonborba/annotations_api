use annotations_api::{
    dal::Store,
    domain::{notes, schemas},
};
use serde_json::{Value, json};
use std::path::Path;

const OWNER: &str = "authenticated-owner";

async fn setup() -> Store {
    let store = Store::fixture().await;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/document_schema/families/note-original.v1.json");
    let draft: schemas::Draft = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    schemas::draft(&store, draft).await.unwrap();
    schemas::publish(&store, "note-original", 1).await.unwrap();
    notes::sync_display_name(&store, OWNER, "Server verified name")
        .await
        .unwrap();
    store
}

fn document(x: i64) -> Value {
    json!({"page":{"width":1000,"background":{"kind":"blank"}},"items":[
        {"id":"text","kind":"text","x":x,"y":40,"width":304,"height":120,"spans":[{"text":"Synthetic content"}]}
    ]})
}

fn recorded(at: i64, platform: &str) -> Value {
    json!({"at_ms":at,"platform":platform,"actor_id":OWNER})
}

fn history() -> Value {
    json!({"origin":recorded(1796119200000,"linux"),
        "last_content_edit":recorded(1796205600000,"android")})
}

async fn create(store: &Store, provenance: Option<Value>) -> String {
    let mut body = json!({"client_note_id":"synthetic-local-note",
        "representations":{"original":{"document":document(0)}}});
    if let Some(value) = provenance {
        body["provenance"] = value;
    }
    notes::create(store, OWNER, &serde_json::to_vec(&body).unwrap())
        .await
        .unwrap()
        .body["note_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn get(store: &Store, note: &str) -> Value {
    notes::get(store, OWNER, note, notes::View::Both)
        .await
        .unwrap()
}

async fn replace(
    store: &Store,
    note: &str,
    revision: i64,
    key: &str,
    x: i64,
    provenance: Option<Value>,
) -> Value {
    let mut body = json!({"representation":"original","document":document(x)});
    if let Some(value) = provenance {
        body["provenance"] = value;
    }
    notes::replace(
        store,
        OWNER,
        note,
        revision,
        Some(key),
        &serde_json::to_vec(&body).unwrap(),
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn offline_origin_and_content_editor_are_separate_from_cloud_sync_and_metadata() {
    let store = setup().await;
    let note = create(&store, Some(history())).await;
    let first = get(&store, &note).await;
    let provenance = first["provenance"].clone();
    assert_eq!(provenance["origin"]["platform"], "linux");
    assert_eq!(provenance["last_content_edit"]["platform"], "android");
    assert_eq!(provenance["origin"]["actor_name"], "Server verified name");
    assert_eq!(provenance["origin"]["source"], "recorded_on_device");
    assert!(
        first["created_at"].as_i64().unwrap() * 1000
            > provenance["last_content_edit"]["at_ms"].as_i64().unwrap()
    );
    let later = json!({"origin":recorded(1796292000000,"web"),"last_content_edit":recorded(1796292000000,"web")});
    notes::patch(
        &store,
        OWNER,
        &note,
        1,
        Some("title-only"),
        &serde_json::to_vec(&json!({"metadata":{"title":"Renamed"},"provenance":later})).unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(get(&store, &note).await["provenance"], provenance);
    replace(&store, &note, 2, "same-body-sync", 0, Some(later.clone())).await;
    assert_eq!(get(&store, &note).await["provenance"], provenance);
    replace(&store, &note, 3, "content-edit", 8, Some(later.clone())).await;
    let edited = get(&store, &note).await;
    assert_eq!(edited["provenance"]["origin"], provenance["origin"]);
    assert_eq!(edited["provenance"]["last_content_edit"]["platform"], "web");
    // A retry replays the committed receipt and cannot create another edit.
    let replay = replace(&store, &note, 3, "content-edit", 8, Some(later)).await;
    assert_eq!(replay["revision"], 4);
    assert_eq!(get(&store, &note).await, edited);
    let list = notes::list(&store, OWNER, &notes::ListQuery::default())
        .await
        .unwrap();
    assert_eq!(list["items"][0]["provenance"], edited["provenance"]);
    assert!(
        notes::get(&store, "another-owner", &note, notes::View::Both)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn old_rows_have_unknown_origin_and_old_writers_cannot_leave_stale_editor_claims() {
    let store = setup().await;
    let note = create(&store, None).await;
    let first = get(&store, &note).await;
    assert!(first["provenance"]["origin"].is_null());
    replace(&store, &note, 1, "new-writer-edit", 8, Some(history())).await;
    let edited = get(&store, &note).await;
    assert!(edited["provenance"]["origin"].is_null());
    assert_eq!(
        edited["provenance"]["last_content_edit"]["platform"],
        "android"
    );
    replace(&store, &note, 2, "old-writer-sync", 8, None).await;
    assert_eq!(get(&store, &note).await["provenance"], edited["provenance"]);
    replace(&store, &note, 3, "old-writer-edit", 16, None).await;
    let changed = get(&store, &note).await;
    assert!(changed["provenance"]["origin"].is_null());
    assert!(changed["provenance"]["last_content_edit"].is_null());
}

#[tokio::test]
async fn unverified_actors_names_and_stale_saves_never_rewrite_history() {
    let store = setup().await;
    for invalid in [
        json!({"origin":{"at_ms":1796119200000_i64,"platform":"linux","actor_id":"another-owner"}}),
        json!({"origin":{"at_ms":1796119200000_i64,"platform":"linux","actor_name":"Forged name"}}),
    ] {
        let body = json!({"client_note_id":"forged","representations":{"original":{"document":document(0)}},"provenance":invalid});
        assert!(
            notes::create(&store, OWNER, &serde_json::to_vec(&body).unwrap())
                .await
                .is_err()
        );
    }
    let note = create(
        &store,
        Some(json!({"origin":{"at_ms":1796119200000_i64,"platform":"linux"}})),
    )
    .await;
    let before = get(&store, &note).await;
    assert!(before["provenance"]["origin"]["actor_id"].is_null());
    assert!(before["provenance"]["origin"]["actor_name"].is_null());
    let body = json!({"representation":"original","document":document(8),"provenance":history()});
    assert!(
        notes::replace(
            &store,
            OWNER,
            &note,
            99,
            Some("stale-edit"),
            &serde_json::to_vec(&body).unwrap()
        )
        .await
        .is_err()
    );
    assert_eq!(get(&store, &note).await, before);
}
