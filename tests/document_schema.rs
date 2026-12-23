use annotations_api::{
    core::{NOTE_LIMITS, NoteLimits},
    dal::Store,
    domain::{
        App,
        note_documents::{
            self, DocumentError, Family, FileScope, INSTANT_KINDS, ORIGINAL_KINDS, TYPED_KINDS,
        },
        schemas, stroke_samples,
    },
};
use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
};
use tower::ServiceExt;

const OWNER: &str = "fixture-owner";
const FAMILIES: [&str; 3] = ["note-original", "note-typed", "instant-room"];

fn dir(sub: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/document_schema")
        .join(sub)
}
fn read_dir(sub: &str) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = std::fs::read_dir(dir(sub))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::from_str(&text).unwrap(),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}
async fn call(
    router: &Router,
    method: &str,
    uri: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        // The gateway access level of an administrator.
        .header("x-access-level", "1")
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// Register and publish the three families through the existing admin routes.
async fn published() -> Store {
    let store = Store::fixture().await;
    let router = annotations_api::presentation::router(App {
        store: store.clone(),
    });
    for name in FAMILIES {
        let text =
            std::fs::read_to_string(dir("families").join(format!("{name}.v1.json"))).unwrap();
        let draft: Value = serde_json::from_str(&text).unwrap();
        let (status, _) = call(&router, "POST", "/admin/schemas", Some(&draft)).await;
        assert_eq!(status, StatusCode::OK, "draft {name}");
        let (status, _) = call(
            &router,
            "POST",
            &format!("/admin/schemas/{name}/versions/1/publish"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "publish {name}");
    }
    sqlx::raw_sql(
        "INSERT INTO owners(id,display_name) VALUES('fixture-owner','Fixture'),('other-owner','Other');",
    )
    .execute(&store.db)
    .await
    .unwrap();
    store
}
async fn add_file(store: &Store, id: &str, owner: &str, status: &str) {
    sqlx::query("INSERT INTO files(file_id,owner_id,fsm_reference,sha256,size_bytes,content_type,purpose,status,created_at,updated_at) VALUES($1,$2,'fsm-ref',$3,10,'application/octet-stream','attachment',$4,1,1) ON CONFLICT(file_id) DO NOTHING")
        .bind(id)
        .bind(owner)
        .bind("0".repeat(64))
        .bind(status)
        .execute(&store.db)
        .await
        .unwrap();
}
fn limits(fixture: &Value) -> NoteLimits {
    let mut l = NOTE_LIMITS;
    if let Some(o) = fixture["limits"].as_object() {
        for (k, v) in o {
            let v = v.as_u64().unwrap() as usize;
            match k.as_str() {
                "max_items" => l.max_items = v,
                "max_samples_per_stroke" => l.max_samples_per_stroke = v,
                "max_nodes_per_stroke" => l.max_nodes_per_stroke = v,
                "max_document_bytes" => l.max_document_bytes = v,
                _ => panic!("unknown limit {k}"),
            }
        }
    }
    l
}
/// The fixture verdict: parse (raw text only), pure item check, then registry and files.
async fn verdict(store: &Store, fixture: &Value) -> Result<i64, DocumentError> {
    let limits = limits(fixture);
    let name = fixture["family"].as_str().unwrap();
    let version = fixture["schema_version"].as_i64().unwrap();
    let document = match fixture["document_text"].as_str() {
        Some(text) => note_documents::parse_document(text.as_bytes(), &limits)?,
        None => fixture["document"].clone(),
    };
    let family = Family::parse(name).unwrap();
    note_documents::check_document(family, version, &document, &limits)?;
    let files: HashSet<String> = fixture["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let scope = if family == Family::Instant {
        FileScope::Room(&files)
    } else {
        for f in &files {
            add_file(store, f, OWNER, "ready").await;
        }
        FileScope::Owner(OWNER)
    };
    note_documents::validate_document(store, name, Some(version), scope, &document, &limits).await
}

#[tokio::test]
async fn families_are_published_through_the_admin_routes() {
    let store = published().await;
    let router = annotations_api::presentation::router(App {
        store: store.clone(),
    });
    let (_, list) = call(&router, "GET", "/admin/schemas", None).await;
    for name in FAMILIES {
        assert!(
            list.as_array().unwrap().iter().any(|s| s["name"] == name
                && s["version"] == 1
                && s["status"] == "published"
                && s["is_default"] == true),
            "{name} is published"
        );
    }
    // A registry entry alone does not teach the server a new version.
    let draft = json!({"name":"note-original","version":4,"fields":[{"path":"items","field_type":"array","required":true}]});
    let (status, _) = call(&router, "POST", "/admin/schemas", Some(&draft)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    // The MVP article validator does not accept note documents.
    let body = json!({"page":{"width":96,"background":{"kind":"blank"}},"items":[]});
    assert!(
        schemas::validate(&store, "note-original", None, &body)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn every_fixture_gives_its_expected_verdict() {
    let store = published().await;
    let mut failures = vec![];
    for sub in ["valid", "invalid"] {
        for (file, fixture) in read_dir(sub) {
            let got = verdict(&store, &fixture).await;
            let expect = &fixture["expect"];
            let ok = match (&got, expect["valid"].as_bool().unwrap()) {
                (Ok(_), true) => true,
                (Err(e), false) => {
                    e.code == expect["code"].as_str().unwrap()
                        && e.path == expect["path"].as_str().unwrap()
                }
                _ => false,
            };
            if !ok {
                failures.push(format!("{sub}/{file}: got {got:?}, expected {expect}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    if let annotations_api::dal::documents::Documents::Memory(m) = &store.docs {
        assert!(
            m.lock().unwrap().is_empty(),
            "validation writes no document"
        );
    }
}

#[test]
fn fixtures_cover_every_kind_and_every_rule() {
    let mut kinds: BTreeSet<(String, String)> = BTreeSet::new();
    for (_, f) in read_dir("valid") {
        let family = f["family"].as_str().unwrap().to_string();
        let doc = &f["document"];
        let list = doc["items"]
            .as_array()
            .or(doc["blocks"].as_array())
            .unwrap();
        for item in list {
            kinds.insert((family.clone(), item["kind"].as_str().unwrap().to_string()));
            if item["kind"] == "shape" {
                kinds.insert((
                    family.clone(),
                    format!("shape:{}", item["shape"].as_str().unwrap()),
                ));
            }
        }
    }
    let mut missing = vec![];
    for (family, list) in [
        ("note-original", &ORIGINAL_KINDS[..]),
        ("note-typed", &TYPED_KINDS[..]),
        ("instant-room", &INSTANT_KINDS[..]),
    ] {
        for k in list {
            if !kinds.contains(&(family.to_string(), k.to_string())) {
                missing.push(format!("{family}:{k}"));
            }
        }
    }
    for s in ["circle", "rectangle", "triangle", "path"] {
        if !kinds.contains(&("note-original".into(), format!("shape:{s}"))) {
            missing.push(format!("shape:{s}"));
        }
    }
    let codes: BTreeSet<String> = read_dir("invalid")
        .into_iter()
        .map(|(_, f)| f["expect"]["code"].as_str().unwrap().to_string())
        .collect();
    // schema_not_published and storage_unavailable depend on server state and are
    // tested in Rust below; every other code has a fixture.
    for code in [
        "invalid_json",
        "non_finite_number",
        "document_too_large",
        "too_many_items",
        "too_many_samples",
        "too_many_nodes",
        "unsupported_schema_version",
        "invalid_type",
        "missing_field",
        "unknown_field",
        "unknown_kind",
        "kind_not_allowed",
        "invalid_variant",
        "invalid_id",
        "invalid_reference",
        "duplicate_id",
        "out_of_bounds",
        "out_of_range",
        "invalid_size",
        "invalid_color",
        "invalid_url",
        "markup_not_allowed",
        "invalid_text",
        "empty_array",
        "invalid_count",
        "invalid_sample_order",
        "invalid_samples",
        "missing_reference",
        "missing_file",
        "group_cycle",
        "multiple_groups",
    ] {
        if !codes.contains(code) {
            missing.push(format!("code:{code}"));
        }
    }
    assert!(missing.is_empty(), "missing fixtures: {missing:?}");
}

#[tokio::test]
async fn files_must_be_ready_files_of_the_owner_and_schema_must_be_published() {
    let store = published().await;
    let body = json!({"page":{"width":500,"background":{"kind":"blank"}},"items":[{"id":"i1","kind":"image","x":0,"y":0,"width":16,"height":10,"file_id":"f1"}]});
    add_file(&store, "f1", "other-owner", "ready").await;
    let run = |owner: &'static str| {
        let store = store.clone();
        let body = body.clone();
        async move {
            note_documents::validate_document(
                &store,
                "note-original",
                None,
                FileScope::Owner(owner),
                &body,
                &NOTE_LIMITS,
            )
            .await
        }
    };
    assert_eq!(run(OWNER).await.unwrap_err().code, "missing_file");
    assert_eq!(run("other-owner").await, Ok(1));
    add_file(&store, "f2", OWNER, "uploading").await;
    let pending = json!({"page":{"width":500,"background":{"kind":"blank"}},"items":[{"id":"i1","kind":"file_card","x":0,"y":0,"width":16,"height":10,"file_id":"f2"}]});
    assert_eq!(
        note_documents::validate_document(
            &store,
            "note-original",
            None,
            FileScope::Owner(OWNER),
            &pending,
            &NOTE_LIMITS
        )
        .await
        .unwrap_err()
        .code,
        "missing_file"
    );
    let fresh = Store::fixture().await;
    assert_eq!(
        note_documents::validate_document(
            &fresh,
            "note-typed",
            None,
            FileScope::Owner(OWNER),
            &json!({"blocks":[]}),
            &NOTE_LIMITS
        )
        .await
        .unwrap_err()
        .code,
        "schema_not_published"
    );
    let e: annotations_api::core::Error = DocumentError::new("group_cycle", "items[2]").into();
    assert_eq!(e.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        e.1,
        "group_cycle: Groups must not contain themselves at items[2]"
    );
}

/// Measurement used to set `NOTE_LIMITS`. Run with `--nocapture` to see the numbers.
/// Assumptions: a page 1000 units wide, handwriting sampled at 240 Hz (the highest
/// common stylus rate), 0.35 s per stroke, one editable node per 10 samples,
/// column-wise integer samples (1/100 page units), pressure and tilt present.
#[test]
fn realistic_notes_fit_the_limits() {
    fn stroke(i: usize, samples: usize) -> Value {
        // Integer columns: x and y in 1/100 page units, t in ms, pressure 0 to 1000,
        // tilt in milliradians.
        let x0 = 40.0 + (i % 40) as f64 * 23.0;
        let y0 = 60.0 + (i / 40) as f64 * 36.0;
        let q = |v: f64| (v * 100.0).round() as i64;
        let a = |k: usize| k as f64 / samples as f64;
        let xs: Vec<i64> = (0..samples).map(|k| q(x0 + a(k) * 18.37)).collect();
        let ys: Vec<i64> = (0..samples)
            .map(|k| q(y0 + (a(k) * std::f64::consts::TAU).sin() * 9.13))
            .collect();
        let ts: Vec<usize> = (0..samples).map(|k| k * 1000 / 240).collect();
        let ps: Vec<i64> = (0..samples)
            .map(|k| (350.0 + a(k) * 410.0).round() as i64)
            .collect();
        let tilts: Vec<i64> = (0..samples)
            .map(|k| (610.0 + a(k) * 130.0).round() as i64)
            .collect();
        let n: Vec<Value> = (0..samples.div_ceil(10))
            .map(|k| {
                let j = (k * 10).min(samples - 1);
                json!({"x":xs[j],"y":ys[j],"in":{"x":xs[j] - 211,"y":ys[j]},"out":{"x":xs[j] + 211,"y":ys[j]},"mode":"smooth","corner":false,"sample":j})
            })
            .collect();
        json!({"id":format!("s{i}"),"kind":"stroke","tool":"round","brush_version":1,"width":2.5,"color":"#000000FF","opacity":1,"samples":stroke_samples::encode(&stroke_samples::Columns{x:xs,y:ys,t:ts.iter().map(|t|*t as i64).collect(),pressure:Some(ps),tilt:Some(tilts)}),"nodes":n})
    }
    let samples = (240.0_f64 * 0.35).round() as usize;
    let one = serde_json::to_vec(&stroke(0, samples)).unwrap().len();
    let parts = stroke(0, samples);
    let sample_bytes = serde_json::to_vec(&parts["samples"]).unwrap().len();
    let node_bytes = serde_json::to_vec(&parts["nodes"]).unwrap().len();
    let one_120 = serde_json::to_vec(&stroke(0, samples / 2)).unwrap().len();
    let dense_page = 800; // about 250 words with 3 strokes per word
    let page = |strokes: usize| json!({"page":{"width":1000,"background":{"kind":"ruled","spacing":32,"visibility":0.4}},"items":(0..strokes).map(|i|stroke(i, samples)).collect::<Vec<_>>()});
    let page_bytes = serde_json::to_vec(&page(dense_page)).unwrap().len();
    let long = stroke(0, 7_200); // one 30 s continuous stroke at 240 Hz
    let long_bytes = serde_json::to_vec(&long).unwrap().len();
    let fit = NOTE_LIMITS.max_document_bytes / one;
    println!(
        "samples per stroke {samples}; bytes per stroke {one} (samples {sample_bytes}, nodes {node_bytes}; at 120 Hz {one_120}); dense page {dense_page} strokes = {page_bytes} bytes; 30 s stroke = {long_bytes} bytes; strokes that fit the byte limit {fit}"
    );
    // The target of annotations#19: 30 dense pages in one note.
    let thirty = page(30 * dense_page);
    let thirty_bytes = serde_json::to_vec(&thirty).unwrap().len();
    println!(
        "30 dense pages: {thirty_bytes} bytes, {} strokes",
        30 * dense_page
    );
    let ok = note_documents::check_document(Family::Original, 1, &thirty, &NOTE_LIMITS);
    assert!(ok.is_ok(), "{ok:?}");
    assert!(thirty_bytes < NOTE_LIMITS.max_document_bytes);
    assert!(30 * dense_page <= NOTE_LIMITS.max_items);
    assert!(page_bytes < NOTE_LIMITS.max_document_bytes);
    let long_doc = json!({"page":{"width":1000,"background":{"kind":"blank"}},"items":[long]});
    let ok = note_documents::check_document(Family::Original, 1, &long_doc, &NOTE_LIMITS);
    assert!(ok.is_ok(), "{ok:?}");
}

#[tokio::test]
async fn original_v2_is_opt_in_and_validates_styled_typed_cells() {
    let store = published().await;
    let draft: schemas::Draft = serde_json::from_str(
        &std::fs::read_to_string(dir("families").join("note-original.v2.json")).unwrap(),
    )
    .unwrap();
    schemas::draft(&store, draft).await.unwrap();
    assert!(schemas::publish(&store, "note-original", 2).await.is_err());
    schemas::publish_with_default(&store, "note-original", 2, false)
        .await
        .unwrap();
    assert_eq!(
        schemas::published_fields(&store, "note-original", None)
            .await
            .unwrap()
            .0,
        1
    );
    let document = json!({"page":{"width":1000,"background":{"kind":"blank"}},"items":[{
        "id":"table1","kind":"table","x":0,"y":0,"width":800,"height":72,"header":true,
        "columns":[{"name":"Rate","type":"percentage"},{"name":"Date","type":"date"}],
        "rows":[{"cells":[{"type":"percentage","spans":[{"text":"25%","bold":true,"color":"#FF0000FF"}]},{"type":"date","spans":[{"text":"2026-12-10","italic":true}]}]}]
    }]});
    assert!(
        note_documents::validate_document_files(
            &store,
            "note-original",
            Some(2),
            FileScope::Owner(OWNER),
            &document,
            &NOTE_LIMITS
        )
        .await
        .is_ok()
    );
    assert_eq!(
        note_documents::check_document(Family::Original, 1, &document, &NOTE_LIMITS)
            .unwrap_err()
            .code,
        "unknown_kind"
    );
    assert_eq!(
        note_documents::check_document(Family::Instant, 2, &document, &NOTE_LIMITS)
            .unwrap_err()
            .code,
        "unsupported_schema_version"
    );
    let mut invalid = document.clone();
    invalid["items"][0]["rows"][0]["cells"][1]["spans"][0]["text"] = json!("2026-02-30");
    assert_eq!(
        note_documents::check_document(Family::Original, 2, &invalid, &NOTE_LIMITS)
            .unwrap_err()
            .code,
        "invalid_type"
    );
    let mut invalid = document.clone();
    invalid["items"][0]["rows"][0]["cells"][0]["spans"][0]["text"] = json!("NaN");
    assert_eq!(
        note_documents::check_document(Family::Original, 2, &invalid, &NOTE_LIMITS)
            .unwrap_err()
            .code,
        "invalid_type"
    );
    let mut invalid = document.clone();
    invalid["items"][0]["rows"][0]["cells"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert_eq!(
        note_documents::check_document(Family::Original, 2, &invalid, &NOTE_LIMITS)
            .unwrap_err()
            .code,
        "invalid_count"
    );
}

#[tokio::test]
async fn filtered_live_formats_are_opt_in_and_older_formats_reject_filter_fields() {
    let store = published().await;
    for (name, version) in [("note-original", 3), ("note-typed", 2)] {
        let draft = serde_json::from_str(
            &std::fs::read_to_string(dir("families").join(format!("{name}.v{version}.json")))
                .unwrap(),
        )
        .unwrap();
        schemas::draft(&store, draft).await.unwrap();
        assert!(schemas::publish(&store, name, version).await.is_err());
        schemas::publish_with_default(&store, name, version, false)
            .await
            .unwrap();
        assert_eq!(
            schemas::published_fields(&store, name, None)
                .await
                .unwrap()
                .0,
            1
        );
    }
    let card = json!({"id":"live1","kind":"reports_embed","x":0,"y":0,"width":480,"height":320,"report_id":"sales","project_slug":"work","report_slug":"sales","dataset_id":"daily","mode":"live","source":"link","period_field":"day","period_from":"2026-01-01","period_to":"2026-01-31"});
    let document =
        json!({"page":{"width":1000,"background":{"kind":"blank"}},"items":[card.clone()]});
    assert!(
        note_documents::validate_document(
            &store,
            "note-original",
            Some(3),
            FileScope::Owner(OWNER),
            &document,
            &NOTE_LIMITS
        )
        .await
        .is_ok()
    );
    let mut nullable = document.clone();
    for key in ["period_field", "period_from", "period_to"] {
        nullable["items"][0][key] = Value::Null;
    }
    assert!(note_documents::check_document(Family::Original, 3, &nullable, &NOTE_LIMITS).is_ok());
    for version in [1, 2] {
        assert_eq!(
            note_documents::check_document(Family::Original, version, &document, &NOTE_LIMITS)
                .unwrap_err()
                .code,
            "unknown_field"
        );
    }
    let mut typed_card = card.clone();
    for key in ["x", "y", "width", "height"] {
        typed_card.as_object_mut().unwrap().remove(key);
    }
    let typed = json!({"blocks":[typed_card]});
    assert!(
        note_documents::validate_document(
            &store,
            "note-typed",
            Some(2),
            FileScope::Owner(OWNER),
            &typed,
            &NOTE_LIMITS
        )
        .await
        .is_ok()
    );
    assert!(note_documents::check_document(Family::Typed, 1, &typed, &NOTE_LIMITS).is_err());
    for (key, value) in [
        ("period_field", json!("day&admin=true")),
        ("period_from", json!("2026-02-30")),
        ("period_to", json!("2025-01-01")),
        ("mode", json!("snapshot")),
    ] {
        let mut bad = document.clone();
        bad["items"][0][key] = value;
        assert!(note_documents::check_document(Family::Original, 3, &bad, &NOTE_LIMITS).is_err());
    }
    let mut partial = document;
    partial["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("period_to");
    assert!(note_documents::check_document(Family::Original, 3, &partial, &NOTE_LIMITS).is_err());
}

#[tokio::test]
async fn csv_table_column_widths_and_row_heights_validate_across_all_families() {
    let store = published().await;
    add_file(&store, "csv-1", OWNER, "ready").await;

    let paper_doc = |item: Value| {
        json!({
            "page": {"width": 1000, "background": {"kind": "blank"}},
            "items": [item]
        })
    };
    let typed_doc = |block: Value| json!({"blocks": [block]});

    // Valid sparse maps, empty maps, boundary values, and omitted fields across all families.
    let valid_cases = [
        json!({"id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1"}),
        json!({
            "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1",
            "column_widths": {"0": 220, "3": 64},
            "row_heights": {"0": 36, "2": 84}
        }),
        json!({
            "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1",
            "column_widths": {},
            "row_heights": {}
        }),
        json!({
            "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1",
            "column_widths": {"0": 48, "100000": 800, "5": 120.5},
            "row_heights": {"0": 22, "100000": 400, "7": 28.25}
        }),
    ];

    let room_files: HashSet<String> = ["csv-1".to_string()].into_iter().collect();
    for item in &valid_cases {
        let doc = paper_doc(item.clone());
        for version in [1, 2, 3] {
            note_documents::check_document(Family::Original, version, &doc, &NOTE_LIMITS)
                .unwrap_or_else(|e| panic!("note-original v{version} failed: {e:?}"));
        }
        note_documents::validate_document(
            &store,
            "note-original",
            Some(1),
            FileScope::Owner(OWNER),
            &doc,
            &NOTE_LIMITS,
        )
        .await
        .unwrap();
        note_documents::validate_document(
            &store,
            "instant-room",
            Some(1),
            FileScope::Room(&room_files),
            &doc,
            &NOTE_LIMITS,
        )
        .await
        .unwrap();

        let mut block = item.clone();
        for key in ["x", "y", "width", "height"] {
            block.as_object_mut().unwrap().remove(key);
        }
        let tdoc = typed_doc(block);
        for version in [1, 2] {
            note_documents::check_document(Family::Typed, version, &tdoc, &NOTE_LIMITS)
                .unwrap_or_else(|e| panic!("note-typed v{version} failed: {e:?}"));
        }
        note_documents::validate_document(
            &store,
            "note-typed",
            Some(1),
            FileScope::Owner(OWNER),
            &tdoc,
            &NOTE_LIMITS,
        )
        .await
        .unwrap();
    }

    // Exact maximum entry count (512) passes; 513 fails with invalid_count.
    let map_of = |count: usize, value: f64| -> Value {
        let mut m = serde_json::Map::new();
        for i in 0..count {
            m.insert(i.to_string(), json!(value));
        }
        Value::Object(m)
    };
    let max_valid = paper_doc(json!({
        "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1",
        "column_widths": map_of(512, 120.0),
        "row_heights": map_of(512, 32.0)
    }));
    assert!(note_documents::check_document(Family::Original, 1, &max_valid, &NOTE_LIMITS).is_ok());

    let too_many_cols = paper_doc(json!({
        "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1",
        "column_widths": map_of(513, 120.0)
    }));
    assert_eq!(
        note_documents::check_document(Family::Original, 1, &too_many_cols, &NOTE_LIMITS)
            .unwrap_err(),
        DocumentError::new("invalid_count", "items[0].column_widths")
    );
    let too_many_rows = paper_doc(json!({
        "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1",
        "row_heights": map_of(513, 32.0)
    }));
    assert_eq!(
        note_documents::check_document(Family::Instant, 1, &too_many_rows, &NOTE_LIMITS)
            .unwrap_err(),
        DocumentError::new("invalid_count", "items[0].row_heights")
    );

    // Non-object values (including null) fail with invalid_type at the field path.
    for field in ["column_widths", "row_heights"] {
        for bad in [
            Value::Null,
            json!([]),
            json!(120),
            json!("120"),
            json!(true),
        ] {
            let mut item = json!({
                "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1"
            });
            item[field] = bad;
            assert_eq!(
                note_documents::check_document(Family::Original, 1, &paper_doc(item), &NOTE_LIMITS)
                    .unwrap_err(),
                DocumentError::new("invalid_type", format!("items[0].{field}"))
            );
        }
    }

    // Non-canonical keys and keys above 100000 fail with invalid_type at field.<key>.
    for bad_key in [
        "-1",
        "01",
        "00",
        "+1",
        "col0",
        "",
        " 1",
        "100001",
        "999999999999999999999999",
    ] {
        let mut m = serde_json::Map::new();
        m.insert(bad_key.to_string(), json!(120));
        let doc = paper_doc(json!({
            "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1",
            "column_widths": Value::Object(m)
        }));
        assert_eq!(
            note_documents::check_document(Family::Original, 1, &doc, &NOTE_LIMITS).unwrap_err(),
            DocumentError::new("invalid_type", format!("items[0].column_widths.{bad_key}"))
        );
    }

    // Non-number values fail with invalid_type at field.<key>.
    for bad_val in [json!("120"), Value::Null, json!(true), json!([]), json!({})] {
        let doc = paper_doc(json!({
            "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1",
            "column_widths": {"0": bad_val}
        }));
        assert_eq!(
            note_documents::check_document(Family::Original, 1, &doc, &NOTE_LIMITS).unwrap_err(),
            DocumentError::new("invalid_type", "items[0].column_widths.0")
        );
    }

    // <= 0 fails with invalid_size; out-of-range values fail with out_of_range.
    for (field, val, expected_code) in [
        ("column_widths", json!(0), "invalid_size"),
        ("column_widths", json!(-10), "invalid_size"),
        ("column_widths", json!(47.99), "out_of_range"),
        ("column_widths", json!(800.01), "out_of_range"),
        ("row_heights", json!(0), "invalid_size"),
        ("row_heights", json!(-1), "invalid_size"),
        ("row_heights", json!(21.99), "out_of_range"),
        ("row_heights", json!(400.01), "out_of_range"),
    ] {
        let mut item = json!({
            "id": "c1", "kind": "csv_table", "x": 0, "y": 0, "width": 480, "height": 320, "file_id": "csv-1"
        });
        item[field] = json!({"0": val});
        assert_eq!(
            note_documents::check_document(Family::Original, 1, &paper_doc(item), &NOTE_LIMITS)
                .unwrap_err(),
            DocumentError::new(expected_code, format!("items[0].{field}.0"))
        );

        let mut typed_block = json!({"id": "c1", "kind": "csv_table", "file_id": "csv-1"});
        typed_block[field] = json!({"0": val});
        assert_eq!(
            note_documents::check_document(Family::Typed, 1, &typed_doc(typed_block), &NOTE_LIMITS)
                .unwrap_err(),
            DocumentError::new(expected_code, format!("blocks[0].{field}.0"))
        );
    }

    // Non-finite JSON numbers in column_widths are rejected by parse_document.
    let non_finite_raw = r#"{"page":{"width":1000,"background":{"kind":"blank"}},"items":[{"id":"c1","kind":"csv_table","x":0,"y":0,"width":480,"height":320,"file_id":"csv-1","column_widths":{"0":1e999}}]}"#;
    assert_eq!(
        note_documents::parse_document(non_finite_raw.as_bytes(), &NOTE_LIMITS)
            .unwrap_err()
            .code,
        "non_finite_number"
    );

    // Other card kinds still reject column_widths and row_heights.
    for kind in ["file_card", "pdf_preview"] {
        let doc = paper_doc(json!({
            "id": "f1", "kind": kind, "x": 0, "y": 0, "width": 320, "height": 120, "file_id": "csv-1",
            "column_widths": {"0": 120}
        }));
        assert_eq!(
            note_documents::check_document(Family::Original, 1, &doc, &NOTE_LIMITS).unwrap_err(),
            DocumentError::new("unknown_field", "items[0].column_widths")
        );
    }
}

#[test]
fn voice_metadata_is_optional_on_file_cards_and_preserves_timing() {
    let card = json!({"id":"clip","kind":"file_card","file_id":"voice-1"});
    let check = |card: Value| {
        note_documents::check_document(Family::Typed, 1, &json!({"blocks":[card]}), &NOTE_LIMITS)
    };
    assert!(check(card.clone()).is_ok());
    let mut voice = card.clone();
    voice["voice_cues"] = json!([]);
    assert!(check(voice.clone()).is_ok());
    voice["voice_duration_ms"] = json!(850);
    voice["voice_peaks"] = json!([0, 0.4, 1]);
    voice["voice_cues"] = json!([{"start_ms":50,"end_ms":850,"text":"A caption"}]);
    assert!(check(voice.clone()).is_ok());
    let mut invalid = voice.clone();
    invalid["voice_cues"][0]["end_ms"] = json!(50);
    assert!(check(invalid).is_err());
    let mut invalid = voice.clone();
    invalid["voice_peaks"] = json!([1.1]);
    assert!(check(invalid).is_err());
    let mut invalid = card;
    invalid["voice_duration_ms"] = json!(850);
    assert!(check(invalid).is_err());
}
