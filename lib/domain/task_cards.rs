//! Owner task cards and synchronized AI drafts backed by `tasks_api` and Cortex `cortex-t0`.
use crate::{
    dal::{
        Store,
        cortex::OutputStatus,
        tasks_api::{TasksApiClient, TasksRecord, disabled as tasks_disabled},
    },
    domain::notes::{NoteError, allow, parse_body},
};
use axum::http::StatusCode;
use serde::Serialize;
use serde_json::{Value, json};

type R<T> = std::result::Result<T, NoteError>;

pub const CORTEX_T0_MODEL_ID: &str = "cortex-t0";
pub const SIMPLE_DRAFT_KIND: &str = "simple_tasks";

const MAX_TITLE_CHARS: usize = 255;
const MAX_DESC_CHARS: usize = 10_000;
const MAX_SELECTION_CHARS: usize = 20_000;
const INVALID_STATUS_MSG: &str = "status must be idea, todo, in_progress, completed or cancelled";

fn normalize_status(raw: &str) -> R<&'static str> {
    match raw.trim() {
        "idea" => Ok("idea"),
        "todo" | "open" => Ok("todo"),
        "in_progress" => Ok("in_progress"),
        "completed" => Ok("completed"),
        "cancelled" | "canceled" => Ok("cancelled"),
        _ => Err(NoteError::invalid(
            "invalid_task_status",
            INVALID_STATUS_MSG,
        )),
    }
}

fn require_tasks_api(store: &Store) -> R<&dyn TasksApiClient> {
    if !store.tasks_api.is_configured() {
        return Err(NoteError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "tasks_unavailable",
            "Tasks service integration is not configured",
        ));
    }
    Ok(store.tasks_api.as_ref())
}

fn token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_graphic())
}

fn check_title(s: &str) -> R<String> {
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > MAX_TITLE_CHARS
        || trimmed.chars().any(char::is_control)
    {
        return Err(NoteError::invalid(
            "invalid_task_title",
            "title must be 1 to 255 characters without control characters",
        ));
    }
    Ok(trimmed.to_string())
}

fn check_iso_date(field: &str, code: &'static str, s: &str) -> R<String> {
    let trimmed = s.trim();
    chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        .ok()
        .filter(|d| d.format("%Y-%m-%d").to_string() == trimmed)
        .ok_or_else(|| NoteError::invalid(code, format!("{field} must use YYYY-MM-DD")))?;
    Ok(trimmed.to_string())
}

#[derive(Serialize)]
struct TaskCardView<'a> {
    task_id: &'a str,
    title: &'a str,
    description: Option<&'a str>,
    due_date: Option<&'a str>,
    status: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    visibility: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<&'a str>,
}

fn to_json(item: &TasksRecord) -> Value {
    let card = TaskCardView {
        task_id: &item.id,
        title: &item.title,
        description: item.description.as_deref().filter(|s| !s.is_empty()),
        due_date: item.due_date.as_deref(),
        status: &item.status,
        visibility: item.visibility.as_deref(),
        revision: item.revision,
        created_at: item.created_at.as_deref(),
        updated_at: item.updated_at.as_deref(),
    };
    serde_json::to_value(card).expect("TaskCardView serializes cleanly")
}

/// `GET /tasks`: list tasks from the owner's `annotations` workspace in `tasks_api`.
pub async fn list(
    store: &Store,
    owner: &str,
    q: Option<&str>,
    status: Option<&str>,
    cursor: Option<&str>,
    limit: i64,
) -> R<Value> {
    let client = require_tasks_api(store)?;
    let canonical_status = match status {
        None => None,
        Some(st) => Some(normalize_status(st)?),
    };
    let needle = q.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
    let cursor = cursor.map(str::trim).filter(|s| !s.is_empty());
    let limit = limit.clamp(1, 100);

    let ws_id = client.ensure_owner_workspace(owner).await?;
    let page = client
        .list_tasks(owner, &ws_id, canonical_status, cursor, limit)
        .await?;

    let items: Vec<Value> = page
        .items
        .iter()
        .filter(|item| {
            needle.as_ref().is_none_or(|n| {
                item.title.to_lowercase().contains(n)
                    || item
                        .description
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(n)
            })
        })
        .map(to_json)
        .collect();

    Ok(json!({
        "items": items,
        "next_cursor": page.next_cursor,
        "has_more": page.has_more,
    }))
}

/// `POST /tasks`: create a task in the owner's `annotations` workspace via `tasks_api`.
pub async fn create(store: &Store, owner: &str, raw: &[u8]) -> R<Value> {
    let client = require_tasks_api(store)?;
    let body = parse_body(raw)?;
    allow(&body, &["title", "description", "due_date", "status"], "")?;
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| NoteError::invalid("invalid_task_title", "title is required"))?;
    let title = check_title(title)?;

    let description = match body.get("description") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if s.chars().count() > MAX_DESC_CHARS {
                return Err(NoteError::invalid(
                    "description_too_long",
                    "description is too long",
                ));
            }
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Some(_) => {
            return Err(NoteError::invalid(
                "invalid_type",
                "description must be a string",
            ));
        }
    };
    let due_date = match body.get("due_date") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(check_iso_date("due_date", "invalid_due_date", s)?),
        Some(_) => {
            return Err(NoteError::invalid(
                "invalid_due_date",
                "due_date must use YYYY-MM-DD",
            ));
        }
    };
    let status = match body.get("status") {
        None => "todo",
        Some(Value::String(s)) => normalize_status(s)?,
        Some(_) => {
            return Err(NoteError::invalid(
                "invalid_task_status",
                INVALID_STATUS_MSG,
            ));
        }
    };

    let ws_id = client.ensure_owner_workspace(owner).await?;
    let mut payload = json!({
        "title": title,
        "status": status,
    });
    if let Some(desc) = description {
        payload["description"] = Value::String(desc);
    }
    if let Some(due) = due_date {
        payload["due_date"] = Value::String(due);
    }
    let created = client.create_task(owner, &ws_id, payload).await?;
    Ok(to_json(&created))
}

async fn load_owned_task(
    client: &dyn TasksApiClient,
    owner: &str,
    task_id: &str,
) -> R<TasksRecord> {
    if !token(task_id) {
        return Err(NoteError::not_found());
    }
    let ws_id = client.ensure_owner_workspace(owner).await?;
    let item = client.get_task(owner, task_id).await?;
    if item.workspace_id != ws_id {
        return Err(NoteError::not_found());
    }
    Ok(item)
}

/// `GET /tasks/{task_id}`: read one task owned by the caller.
pub async fn get(store: &Store, owner: &str, task_id: &str) -> R<Value> {
    let client = require_tasks_api(store)?;
    let item = load_owned_task(client, owner, task_id).await?;
    Ok(to_json(&item))
}

/// `PATCH /tasks/{task_id}`: update fields on a task owned by the caller.
pub async fn update(store: &Store, owner: &str, task_id: &str, raw: &[u8]) -> R<Value> {
    let client = require_tasks_api(store)?;
    let body = parse_body(raw)?;
    allow(
        &body,
        &["title", "description", "due_date", "status", "revision"],
        "",
    )?;
    if body.is_empty() {
        return Err(NoteError::invalid(
            "empty_update",
            "Provide at least one field to update",
        ));
    }

    let mut patch = serde_json::Map::new();
    if let Some(val) = body.get("title") {
        let s = val
            .as_str()
            .ok_or_else(|| NoteError::invalid("invalid_task_title", "title must be a string"))?;
        patch.insert("title".into(), Value::String(check_title(s)?));
    }
    if let Some(val) = body.get("description") {
        match val {
            Value::Null => {
                patch.insert("description".into(), Value::Null);
            }
            Value::String(s) => {
                if s.chars().count() > MAX_DESC_CHARS {
                    return Err(NoteError::invalid(
                        "description_too_long",
                        "description is too long",
                    ));
                }
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    patch.insert("description".into(), Value::Null);
                } else {
                    patch.insert("description".into(), Value::String(trimmed.to_owned()));
                }
            }
            _ => {
                return Err(NoteError::invalid(
                    "invalid_type",
                    "description must be a string",
                ));
            }
        }
    }
    if let Some(val) = body.get("due_date") {
        match val {
            Value::Null => {
                patch.insert("due_date".into(), Value::Null);
            }
            Value::String(s) => {
                let d = check_iso_date("due_date", "invalid_due_date", s)?;
                patch.insert("due_date".into(), Value::String(d));
            }
            _ => {
                return Err(NoteError::invalid(
                    "invalid_due_date",
                    "due_date must use YYYY-MM-DD",
                ));
            }
        }
    }
    if let Some(val) = body.get("status") {
        let s = val
            .as_str()
            .ok_or_else(|| NoteError::invalid("invalid_task_status", INVALID_STATUS_MSG))?;
        patch.insert("status".into(), Value::String(normalize_status(s)?.into()));
    }
    if let Some(val) = body.get("revision") {
        let rev = val
            .as_i64()
            .filter(|&r| r > 0)
            .ok_or_else(|| NoteError::invalid("invalid_revision", "revision must be positive"))?;
        patch.insert("revision".into(), json!(rev));
    }

    let _ = load_owned_task(client, owner, task_id).await?;
    let updated = client
        .update_task(owner, task_id, Value::Object(patch))
        .await?;
    Ok(to_json(&updated))
}

/// `DELETE /tasks/{task_id}`: delete a task owned by the caller.
pub async fn delete(store: &Store, owner: &str, task_id: &str) -> R<()> {
    let client = require_tasks_api(store)?;
    let _ = load_owned_task(client, owner, task_id).await?;
    client.delete_task(owner, task_id).await?;
    Ok(())
}

// --- Selected-Text AI Extraction (`cortex-t0`) & Synchronized Drafts ---

fn extract_json_payload(raw_text: &str) -> R<Value> {
    let trimmed = raw_text.trim();
    let stripped = if let Some(after_open) = trimmed.strip_prefix("```") {
        let body = after_open
            .strip_prefix("json")
            .unwrap_or(after_open)
            .trim_start_matches(['\r', '\n']);
        body.strip_suffix("```").unwrap_or(body).trim()
    } else {
        trimmed
    };
    if let Ok(val) = serde_json::from_str::<Value>(stripped) {
        return Ok(val);
    }
    if let (Some(start), Some(end)) = (stripped.find('{'), stripped.rfind('}'))
        && start < end
        && let Ok(val) = serde_json::from_str::<Value>(&stripped[start..=end])
    {
        return Ok(val);
    }
    Err(NoteError::invalid(
        "invalid_ai_output",
        "AI extractor did not return valid JSON task items",
    ))
}

fn unix_days_to_iso_date(mut z: i64) -> String {
    z += 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}

fn build_cortex_prompt(selection_text: &str) -> String {
    // Use UTC+7 (Bangkok/ICT) reference date so relative dates ("tomorrow", "next Monday") resolve accurately.
    let today_ict = unix_days_to_iso_date((crate::core::now() + 7 * 3600).div_euclid(86_400));
    format!(
        "Extract actionable simple tasks from the selected note text.\n\
         Today's date is {today_ict} (UTC+7).\n\
         Rules:\n\
         1. Return ONLY a JSON object with shape {{\"items\":[{{\"title\":\"...\",\"description\":null,\"suggested_start_date\":null,\"suggested_due_date\":null}}]}}.\n\
         2. Semantically split or merge as appropriate: one line containing distinct actions may yield multiple task objects, and a multi-sentence block describing one coherent action should merge into a single task with a concise title and helpful description.\n\
         3. Keep dates strictly in YYYY-MM-DD format relative to {today_ict}, or null when no date is implied.\n\
         4. Keep task titles and descriptions in the same language as the selected text.\n\
         5. Output valid JSON only without markdown prose.\n\n\
         Selected text:\n{selection_text}"
    )
}

fn sanitize_extracted_items(parsed: &Value) -> R<Vec<Value>> {
    let items_arr = parsed
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            NoteError::invalid(
                "invalid_ai_output",
                "AI extractor response must contain an items array",
            )
        })?;
    if items_arr.is_empty() {
        return Err(NoteError::invalid(
            "no_tasks_extracted",
            "No actionable tasks could be extracted from selection_text",
        ));
    }

    let mut out = Vec::with_capacity(items_arr.len());
    for entry in items_arr {
        let raw_title = entry.get("title").and_then(Value::as_str).ok_or_else(|| {
            NoteError::invalid("invalid_ai_output", "Each extracted item requires a title")
        })?;
        let title = check_title(raw_title)?;
        let mut item = serde_json::Map::new();
        item.insert("title".into(), Value::String(title));
        if let Some(desc) = entry
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            item.insert(
                "description".into(),
                Value::String(desc.chars().take(MAX_DESC_CHARS).collect()),
            );
        }
        if let Some(start) = entry
            .get("suggested_start_date")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            item.insert(
                "suggested_start_date".into(),
                Value::String(check_iso_date(
                    "suggested_start_date",
                    "invalid_ai_output",
                    start,
                )?),
            );
        }
        if let Some(due) = entry
            .get("suggested_due_date")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            item.insert(
                "suggested_due_date".into(),
                Value::String(check_iso_date(
                    "suggested_due_date",
                    "invalid_ai_output",
                    due,
                )?),
            );
        }
        out.push(Value::Object(item));
    }
    Ok(out)
}

/// `POST /tasks/ai-extract`: extract task proposals with `cortex-t0` and store in `tasks_api` drafts.
pub async fn ai_extract(store: &Store, owner: &str, raw: &[u8]) -> R<Value> {
    let body = parse_body(raw)?;
    allow(
        &body,
        &["selection_text", "source_note_id", "draft_kind"],
        "",
    )?;

    let draft_kind = body
        .get("draft_kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(SIMPLE_DRAFT_KIND);
    if draft_kind != SIMPLE_DRAFT_KIND && !store.allow_complex_ai_drafts {
        return Err(NoteError::new(
            StatusCode::FORBIDDEN,
            "complex_draft_generation_disabled",
            "Complex AI draft generation is disabled; only simple_tasks drafts are enabled.",
        ));
    }

    let selection_text = body
        .get("selection_text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            NoteError::invalid("invalid_selection_text", "selection_text must not be empty")
        })?;
    if selection_text.chars().count() > MAX_SELECTION_CHARS {
        return Err(NoteError::invalid(
            "selection_too_long",
            "selection_text exceeds allowed character limit",
        ));
    }

    let source_note_id = match body.get("source_note_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if token(s.trim()) => Some(s.trim().to_owned()),
        Some(_) => {
            return Err(NoteError::invalid(
                "invalid_source_note_id",
                "source_note_id must be 1 to 128 visible ASCII characters",
            ));
        }
    };

    if !store.cortex.is_configured() {
        return Err(NoteError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "cortex_unavailable",
            "Optional Cortex processing is disabled",
        ));
    }
    let client = require_tasks_api(store)?;

    let prompt = build_cortex_prompt(selection_text);
    let started = store
        .cortex
        .start_chat_with_model(owner, &prompt, Vec::new(), Some(CORTEX_T0_MODEL_ID))
        .await?;

    let output = match started.immediate_output {
        Some(out) => Ok(out),
        None => {
            store
                .cortex
                .get_output(owner, &started.session_id, &started.output_id)
                .await
        }
    };
    let _ = store.cortex.delete_chat(owner, &started.session_id).await;
    let output = output?;

    if !matches!(
        output.status,
        OutputStatus::Completed | OutputStatus::Partial
    ) {
        return Err(NoteError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            output
                .error_code
                .as_deref()
                .unwrap_or("cortex_processing_failed"),
            output
                .error_message
                .unwrap_or_else(|| "Cortex task extraction did not complete".into()),
        ));
    }

    let parsed = extract_json_payload(&output.text)?;
    let items = sanitize_extracted_items(&parsed)?;
    let excerpt: String = selection_text.chars().take(1_000).collect();

    let mut draft_req = json!({
        "draft_kind": draft_kind,
        "model_id": CORTEX_T0_MODEL_ID,
        "source_excerpt": excerpt,
        "items": items,
    });
    if let Some(note_id) = source_note_id {
        draft_req["source_note_id"] = Value::String(note_id);
    }

    let data = client.create_draft(owner, draft_req).await?;
    if !data.is_object() {
        return Err(NoteError::from(tasks_disabled()));
    }
    Ok(data)
}

pub async fn list_drafts(store: &Store, owner: &str, status: Option<&str>) -> R<Value> {
    let client = require_tasks_api(store)?;
    Ok(client.list_drafts(owner, status).await?)
}

pub async fn get_draft(store: &Store, owner: &str, draft_id: &str) -> R<Value> {
    if !token(draft_id) {
        return Err(NoteError::not_found());
    }
    let client = require_tasks_api(store)?;
    Ok(client.get_draft(owner, draft_id).await?)
}

pub async fn update_draft(store: &Store, owner: &str, draft_id: &str, raw: &[u8]) -> R<Value> {
    if !token(draft_id) {
        return Err(NoteError::not_found());
    }
    let client = require_tasks_api(store)?;
    let body = parse_body(raw)?;
    allow(
        &body,
        &["draft_kind", "model_id", "source_excerpt", "items"],
        "",
    )?;
    if let Some(dk) = body.get("draft_kind").and_then(Value::as_str)
        && dk.trim() != SIMPLE_DRAFT_KIND
        && !store.allow_complex_ai_drafts
    {
        return Err(NoteError::new(
            StatusCode::FORBIDDEN,
            "complex_draft_generation_disabled",
            "Complex AI draft generation is disabled; only simple_tasks drafts are enabled.",
        ));
    }
    Ok(client
        .update_draft(owner, draft_id, Value::Object(body))
        .await?)
}

pub async fn apply_draft(store: &Store, owner: &str, draft_id: &str, raw: &[u8]) -> R<Value> {
    if !token(draft_id) {
        return Err(NoteError::not_found());
    }
    let client = require_tasks_api(store)?;
    let mut body = if raw.trim_ascii().is_empty() {
        serde_json::Map::new()
    } else {
        parse_body(raw)?
    };
    allow(&body, &["workspace_id", "list_id", "selected_indices"], "")?;
    if !body.contains_key("workspace_id") {
        let ws_id = client.ensure_owner_workspace(owner).await?;
        body.insert("workspace_id".into(), Value::String(ws_id));
    }
    Ok(client
        .apply_draft(owner, draft_id, Value::Object(body))
        .await?)
}

pub async fn discard_draft(store: &Store, owner: &str, draft_id: &str) -> R<Value> {
    if !token(draft_id) {
        return Err(NoteError::not_found());
    }
    let client = require_tasks_api(store)?;
    Ok(client.discard_draft(owner, draft_id).await?)
}
