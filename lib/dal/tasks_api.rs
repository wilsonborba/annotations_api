//! Server-side HTTP adapter for the Asodya `tasks_api` service.
//! Credentials (`TASKS_API_APP_KEY`) and host (`TASKS_API_URL`) stay on the server only.
use crate::core::{Error, Result};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TasksRecord {
    pub id: String,
    pub workspace_id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    pub status: String,
    #[serde(default)]
    pub visibility: Option<String>,
    #[serde(default)]
    pub revision: Option<i64>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TasksListPage {
    pub items: Vec<TasksRecord>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TasksPublicCard {
    pub public_share_id: String,
    pub title: String,
    pub status: String,
    #[serde(default)]
    pub due_date: Option<String>,
}

pub trait TasksApiClient: Send + Sync {
    fn is_configured(&self) -> bool;
    fn ensure_owner_workspace<'a>(&'a self, owner: &'a str) -> BoxFuture<'a, Result<String>>;
    fn list_tasks<'a>(
        &'a self,
        owner: &'a str,
        workspace_id: &'a str,
        status: Option<&'a str>,
        cursor: Option<&'a str>,
        limit: i64,
    ) -> BoxFuture<'a, Result<TasksListPage>>;
    fn create_task<'a>(
        &'a self,
        owner: &'a str,
        workspace_id: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<TasksRecord>>;
    fn get_task<'a>(
        &'a self,
        owner: &'a str,
        task_id: &'a str,
    ) -> BoxFuture<'a, Result<TasksRecord>>;
    fn update_task<'a>(
        &'a self,
        owner: &'a str,
        task_id: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<TasksRecord>>;
    fn delete_task<'a>(&'a self, owner: &'a str, task_id: &'a str) -> BoxFuture<'a, Result<()>>;
    fn get_public_task<'a>(
        &'a self,
        public_share_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TasksPublicCard>>>;
    fn create_draft<'a>(&'a self, owner: &'a str, payload: Value) -> BoxFuture<'a, Result<Value>>;
    fn list_drafts<'a>(
        &'a self,
        owner: &'a str,
        status: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Value>>;
    fn get_draft<'a>(&'a self, owner: &'a str, draft_id: &'a str) -> BoxFuture<'a, Result<Value>>;
    fn update_draft<'a>(
        &'a self,
        owner: &'a str,
        draft_id: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<Value>>;
    fn apply_draft<'a>(
        &'a self,
        owner: &'a str,
        draft_id: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<Value>>;
    fn discard_draft<'a>(
        &'a self,
        owner: &'a str,
        draft_id: &'a str,
    ) -> BoxFuture<'a, Result<Value>>;
    /// Fetch the authenticated user's read-only closed AI catalog (`GET /drafts/catalog`).
    fn get_ai_catalog<'a>(&'a self, _owner: &'a str) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Ok(json!({})) })
    }
}

pub fn disabled() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "tasks_unavailable: Tasks service integration is not configured".into(),
    )
}

pub struct DisabledTasksApi;

impl TasksApiClient for DisabledTasksApi {
    fn is_configured(&self) -> bool {
        false
    }
    fn ensure_owner_workspace<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(async { Err(disabled()) })
    }
    fn list_tasks<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Option<&'a str>,
        _: Option<&'a str>,
        _: i64,
    ) -> BoxFuture<'a, Result<TasksListPage>> {
        Box::pin(async { Err(disabled()) })
    }
    fn create_task<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Value,
    ) -> BoxFuture<'a, Result<TasksRecord>> {
        Box::pin(async { Err(disabled()) })
    }
    fn get_task<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<TasksRecord>> {
        Box::pin(async { Err(disabled()) })
    }
    fn update_task<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Value,
    ) -> BoxFuture<'a, Result<TasksRecord>> {
        Box::pin(async { Err(disabled()) })
    }
    fn delete_task<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Err(disabled()) })
    }
    fn get_public_task<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Option<TasksPublicCard>>> {
        Box::pin(async { Ok(None) })
    }
    fn create_draft<'a>(&'a self, _: &'a str, _: Value) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Err(disabled()) })
    }
    fn list_drafts<'a>(&'a self, _: &'a str, _: Option<&'a str>) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Err(disabled()) })
    }
    fn get_draft<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Err(disabled()) })
    }
    fn update_draft<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Value,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Err(disabled()) })
    }
    fn apply_draft<'a>(&'a self, _: &'a str, _: &'a str, _: Value) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Err(disabled()) })
    }
    fn discard_draft<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async { Err(disabled()) })
    }
}

pub struct HttpTasksApi {
    base_url: String,
    app_key: String,
    http: reqwest::Client,
    workspaces_by_owner: Mutex<HashMap<String, String>>,
}

impl HttpTasksApi {
    pub fn client(
        base_url: String,
        app_key: String,
        http: reqwest::Client,
    ) -> Arc<dyn TasksApiClient> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        let app_key = app_key.trim().to_string();
        if base_url.is_empty() || app_key.is_empty() {
            Arc::new(DisabledTasksApi)
        } else {
            Arc::new(Self {
                base_url,
                app_key,
                http,
                workspaces_by_owner: Mutex::new(HashMap::new()),
            })
        }
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.app_key)
    }

    async fn read_json(&self, resp: reqwest::Response) -> Result<Value> {
        let status = resp.status();
        if let Some(len) = resp.content_length()
            && len as usize > MAX_RESPONSE_BYTES
        {
            return Err(disabled());
        }
        let mut buf = Vec::new();
        let mut resp = resp;
        while let Some(chunk) = resp.chunk().await.map_err(|_| disabled())? {
            if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(disabled());
            }
            buf.extend_from_slice(&chunk);
        }
        let body: Value = serde_json::from_slice(&buf).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(body.get("data").cloned().unwrap_or(body));
        }
        let code = body["message"]["code"].as_str().unwrap_or("");
        let text = body["message"]["text"]
            .as_str()
            .unwrap_or("Tasks service request failed");
        Err(match status {
            StatusCode::NOT_FOUND => Error::missing(),
            StatusCode::FORBIDDEN => Error(
                StatusCode::FORBIDDEN,
                if code.is_empty() {
                    format!("forbidden: {text}")
                } else {
                    format!("{code}: {text}")
                },
            ),
            StatusCode::CONFLICT => Error(
                StatusCode::CONFLICT,
                if code.is_empty() {
                    format!("conflict: {text}")
                } else {
                    format!("{code}: {text}")
                },
            ),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                Error::bad(if code.is_empty() {
                    format!("tasks_rejected: {text}")
                } else {
                    format!("{code}: {text}")
                })
            }
            StatusCode::TOO_MANY_REQUESTS => Error(
                StatusCode::TOO_MANY_REQUESTS,
                "tasks_rate_limited: Tasks rate limit reached".into(),
            ),
            _ => disabled(),
        })
    }
}

fn parse_record(v: &Value) -> Result<TasksRecord> {
    serde_json::from_value::<TasksRecord>(v.clone()).map_err(|_| disabled())
}

fn canonical_owner_key(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn uuids_match(a: &str, b: &str) -> bool {
    let na = canonical_owner_key(a);
    let nb = canonical_owner_key(b);
    !na.is_empty() && na == nb
}

impl TasksApiClient for HttpTasksApi {
    fn is_configured(&self) -> bool {
        true
    }

    fn ensure_owner_workspace<'a>(&'a self, owner: &'a str) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let cache_key = canonical_owner_key(owner);
            if let Some(cached) = self
                .workspaces_by_owner
                .lock()
                .unwrap()
                .get(&cache_key)
                .cloned()
            {
                return Ok(cached);
            }

            let resp = self
                .http
                .get(format!("{}/workspaces", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| disabled())?;
            let data = self.read_json(resp).await?;
            let list = data["workspaces"].as_array().cloned().unwrap_or_default();

            let canonical_slug = format!("annotations-{cache_key}");
            let owner_canonical = list.iter().find(|ws| {
                ws["owner_app_id"] == "annotations"
                    && ws["slug"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&canonical_slug))
            });
            let owner_team = owner_canonical.or_else(|| {
                list.iter().find(|ws| {
                    ws["owner_app_id"] == "annotations"
                        && ws["kind"] == "team"
                        && ws["owner_user_uuid_id"]
                            .as_str()
                            .is_some_and(|u| uuids_match(u, owner))
                })
            });
            let selected = owner_team.or_else(|| {
                list.iter().find(|ws| {
                    ws["owner_app_id"] == "annotations"
                        && ws["owner_user_uuid_id"]
                            .as_str()
                            .is_some_and(|u| uuids_match(u, owner))
                })
            });
            let ws_id = if let Some(ws) = selected {
                ws["id"].as_str().map(str::to_owned).ok_or_else(disabled)?
            } else {
                let create_resp = self
                    .http
                    .post(format!("{}/workspaces", self.base_url))
                    .header("authorization", self.bearer())
                    .header("x-uuid", owner)
                    .json(&json!({
                        "name": "Annotations",
                        "kind": "team",
                        "allow_tasks_app_writes": true,
                        "allow_public_task_sharing": true
                    }))
                    .send()
                    .await
                    .map_err(|_| disabled())?;
                let created = self.read_json(create_resp).await?;
                created["workspace"]["id"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(disabled)?
            };

            self.workspaces_by_owner
                .lock()
                .unwrap()
                .insert(cache_key, ws_id.clone());
            Ok(ws_id)
        })
    }

    fn list_tasks<'a>(
        &'a self,
        owner: &'a str,
        workspace_id: &'a str,
        status: Option<&'a str>,
        cursor: Option<&'a str>,
        limit: i64,
    ) -> BoxFuture<'a, Result<TasksListPage>> {
        Box::pin(async move {
            let mut query: Vec<(&str, String)> = vec![("limit", limit.to_string())];
            if let Some(st) = status {
                query.push(("status", st.to_owned()));
            }
            if let Some(c) = cursor {
                query.push(("cursor", c.to_owned()));
            }
            let resp = self
                .http
                .get(format!("{}/workspaces/{workspace_id}/tasks", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .query(&query)
                .send()
                .await
                .map_err(|_| disabled())?;
            let data = self.read_json(resp).await?;
            serde_json::from_value::<TasksListPage>(data).map_err(|_| disabled())
        })
    }

    fn create_task<'a>(
        &'a self,
        owner: &'a str,
        workspace_id: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<TasksRecord>> {
        Box::pin(async move {
            let resp = self
                .http
                .post(format!("{}/workspaces/{workspace_id}/tasks", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .json(&payload)
                .send()
                .await
                .map_err(|_| disabled())?;
            let data = self.read_json(resp).await?;
            parse_record(&data["task"])
        })
    }

    fn get_task<'a>(
        &'a self,
        owner: &'a str,
        task_id: &'a str,
    ) -> BoxFuture<'a, Result<TasksRecord>> {
        Box::pin(async move {
            let resp = self
                .http
                .get(format!("{}/tasks/{task_id}", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| disabled())?;
            let data = self.read_json(resp).await?;
            parse_record(&data["task"])
        })
    }

    fn update_task<'a>(
        &'a self,
        owner: &'a str,
        task_id: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<TasksRecord>> {
        Box::pin(async move {
            let resp = self
                .http
                .patch(format!("{}/tasks/{task_id}", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .json(&payload)
                .send()
                .await
                .map_err(|_| disabled())?;
            let data = self.read_json(resp).await?;
            parse_record(&data["task"])
        })
    }

    fn delete_task<'a>(&'a self, owner: &'a str, task_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let resp = self
                .http
                .delete(format!("{}/tasks/{task_id}", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| disabled())?;
            let _ = self.read_json(resp).await?;
            Ok(())
        })
    }

    fn get_public_task<'a>(
        &'a self,
        public_share_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<TasksPublicCard>>> {
        Box::pin(async move {
            let resp = self
                .http
                .get(format!("{}/public/tasks/{public_share_id}", self.base_url))
                .send()
                .await
                .map_err(|_| disabled())?;
            if resp.status() == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            let data = self.read_json(resp).await?;
            let card = serde_json::from_value::<TasksPublicCard>(data["public_task"].clone())
                .map_err(|_| disabled())?;
            Ok(Some(card))
        })
    }

    fn create_draft<'a>(&'a self, owner: &'a str, payload: Value) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let resp = self
                .http
                .post(format!("{}/drafts", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .json(&payload)
                .send()
                .await
                .map_err(|_| disabled())?;
            self.read_json(resp).await
        })
    }

    fn list_drafts<'a>(
        &'a self,
        owner: &'a str,
        status: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let mut req = self
                .http
                .get(format!("{}/drafts", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner);
            if let Some(st) = status {
                req = req.query(&[("status", st)]);
            }
            let resp = req.send().await.map_err(|_| disabled())?;
            self.read_json(resp).await
        })
    }

    fn get_draft<'a>(&'a self, owner: &'a str, draft_id: &'a str) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let resp = self
                .http
                .get(format!("{}/drafts/{draft_id}", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| disabled())?;
            self.read_json(resp).await
        })
    }

    fn update_draft<'a>(
        &'a self,
        owner: &'a str,
        draft_id: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let resp = self
                .http
                .patch(format!("{}/drafts/{draft_id}", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .json(&payload)
                .send()
                .await
                .map_err(|_| disabled())?;
            self.read_json(resp).await
        })
    }

    fn apply_draft<'a>(
        &'a self,
        owner: &'a str,
        draft_id: &'a str,
        payload: Value,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let resp = self
                .http
                .post(format!("{}/drafts/{draft_id}/apply", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .json(&payload)
                .send()
                .await
                .map_err(|_| disabled())?;
            self.read_json(resp).await
        })
    }

    fn discard_draft<'a>(
        &'a self,
        owner: &'a str,
        draft_id: &'a str,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let resp = self
                .http
                .post(format!("{}/drafts/{draft_id}/discard", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| disabled())?;
            self.read_json(resp).await
        })
    }

    fn get_ai_catalog<'a>(&'a self, owner: &'a str) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            let resp = self
                .http
                .get(format!("{}/drafts/catalog", self.base_url))
                .header("authorization", self.bearer())
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| disabled())?;
            self.read_json(resp).await
        })
    }
}
