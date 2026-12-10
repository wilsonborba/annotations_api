//! Device-recorded history, private to the note owner and separate from cloud receipt.
use serde_json::{Value, json};
use sqlx::Row;

/// A client can claim only its authenticated account, never another actor or name.
/// An absent actor stays unknown: uploading an offline import is not authorship.
pub fn validate(raw: &Value, owner: &str) -> Result<(), &'static str> {
    let object = raw.as_object().ok_or("invalid_provenance")?;
    if object
        .keys()
        .any(|k| !["origin", "last_content_edit"].contains(&k.as_str()))
    {
        return Err("invalid_provenance");
    }
    for activity in object.values().filter(|v| !v.is_null()) {
        let fields = activity.as_object().ok_or("invalid_provenance_activity")?;
        if fields
            .keys()
            .any(|k| !["at_ms", "platform", "actor_id"].contains(&k.as_str()))
        {
            return Err("invalid_provenance_activity");
        }
        if !fields
            .get("at_ms")
            .and_then(Value::as_i64)
            .is_some_and(|at| (1..=8_640_000_000_000_000).contains(&at))
        {
            return Err("invalid_provenance_time");
        }
        if !fields
            .get("platform")
            .and_then(Value::as_str)
            .is_some_and(|p| {
                [
                    "linux", "android", "macos", "windows", "ios", "web", "fuchsia",
                ]
                .contains(&p)
            })
        {
            return Err("invalid_provenance_platform");
        }
        if let Some(actor) = fields.get("actor_id") {
            if actor.as_str() != Some(owner) {
                return Err("unverified_provenance_actor");
            }
        }
    }
    Ok(())
}

fn recorded(activity: Option<&Value>, owner: &str, name: &str) -> Option<String> {
    let mut activity = activity.filter(|v| v.is_object())?.clone();
    if activity["actor_id"].as_str() == Some(owner) && !name.is_empty() {
        activity["actor_name"] = json!(name);
    }
    activity["source"] = json!("recorded_on_device");
    Some(activity.to_string())
}

/// Called inside the note revision CAS transaction. Origin is accepted only on
/// initial creation. Sync/title-only changes cannot rewrite content history.
pub async fn commit(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    note: &str,
    owner: &str,
    input: Option<&Value>,
    creating: bool,
    content_changed: bool,
) -> Result<(), sqlx::Error> {
    if !creating && !content_changed {
        return Ok(());
    }
    let name = sqlx::query("SELECT display_name FROM owners WHERE id=$1")
        .bind(owner)
        .fetch_optional(&mut **tx)
        .await?
        .map(|r| r.get::<String, _>("display_name"))
        .unwrap_or_default();
    let edit = recorded(input.and_then(|v| v.get("last_content_edit")), owner, &name);
    if creating {
        let origin = recorded(input.and_then(|v| v.get("origin")), owner, &name);
        sqlx::query(
            "INSERT INTO note_provenance(note_id,origin,last_content_edit) VALUES($1,$2,$3)",
        )
        .bind(note)
        .bind(origin)
        .bind(edit)
        .execute(&mut **tx)
        .await?;
    } else {
        // An older writer changed content without recorded history. Clearing
        // prevents a previous editor being misattributed to the new content.
        sqlx::query("INSERT INTO note_provenance(note_id,last_content_edit) VALUES($1,$2) ON CONFLICT(note_id) DO UPDATE SET last_content_edit=excluded.last_content_edit")
            .bind(note).bind(edit).execute(&mut **tx).await?;
    }
    Ok(())
}

pub fn read_row(row: &sqlx::any::AnyRow) -> Value {
    let decode = |key| {
        row.get::<Option<String>, _>(key)
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null)
    };
    json!({"origin": decode("provenance_origin"), "last_content_edit": decode("provenance_edit")})
}
