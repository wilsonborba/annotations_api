//! Adapter for Cortex temporary processing: `/files`, streamed `/chats`, and
//! authenticated owner/app-scoped `/temporary` recovery and cleanup. Always sends `app_id=annotations`, `temporary=true`,
//! `use_memory=false`, `persona_id=null`, `needs_web=false`, and the server-verified `x-uuid`.
use crate::core::{Error, Result};
use axum::http::StatusCode;
use futures_util::StreamExt;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::{future::Future, pin::Pin, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputStatus {
    Running,
    Completed,
    Partial,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug)]
pub struct CortexOutput {
    pub status: OutputStatus,
    pub text: String,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug)]
pub struct StartedChat {
    pub session_id: String,
    pub output_id: String,
    pub immediate_output: Option<CortexOutput>,
}

pub type AcceptanceObserver =
    Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<()>> + Send + Sync>;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait CortexClient: Send + Sync {
    fn is_configured(&self) -> bool;
    fn upload_file<'a>(
        &'a self,
        owner: &'a str,
        filename: &'a str,
        content_type: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<String>>;
    fn start_chat<'a>(
        &'a self,
        owner: &'a str,
        text: &'a str,
        file_ids: Vec<String>,
    ) -> BoxFuture<'a, Result<StartedChat>>;
    fn start_chat_observed<'a>(
        &'a self,
        owner: &'a str,
        text: &'a str,
        file_ids: Vec<String>,
        accepted: AcceptanceObserver,
    ) -> BoxFuture<'a, Result<StartedChat>> {
        Box::pin(async move {
            let started = self.start_chat(owner, text, file_ids).await?;
            accepted(started.session_id.clone(), started.output_id.clone()).await?;
            Ok(started)
        })
    }
    fn get_output<'a>(
        &'a self,
        owner: &'a str,
        session_id: &'a str,
        output_id: &'a str,
    ) -> BoxFuture<'a, Result<CortexOutput>>;
    fn cancel_output<'a>(
        &'a self,
        owner: &'a str,
        session_id: &'a str,
        output_id: &'a str,
    ) -> BoxFuture<'a, Result<CortexOutput>>;
    fn delete_file<'a>(&'a self, _owner: &'a str, _file_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn delete_chat<'a>(&'a self, owner: &'a str, session_id: &'a str) -> BoxFuture<'a, Result<()>>;
}

pub struct DisabledCortex;
impl CortexClient for DisabledCortex {
    fn is_configured(&self) -> bool {
        false
    }
    fn upload_file<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
        _: Vec<u8>,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(async { Err(disabled()) })
    }
    fn start_chat<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: Vec<String>,
    ) -> BoxFuture<'a, Result<StartedChat>> {
        Box::pin(async { Err(disabled()) })
    }
    fn get_output<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<CortexOutput>> {
        Box::pin(async { Err(disabled()) })
    }
    fn cancel_output<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<CortexOutput>> {
        Box::pin(async { Err(disabled()) })
    }
    fn delete_chat<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Err(disabled()) })
    }
}

pub fn disabled() -> Error {
    Error(
        StatusCode::SERVICE_UNAVAILABLE,
        "cortex_unavailable: Optional Cortex processing is disabled".into(),
    )
}

pub struct HttpCortex {
    base_url: String,
    http: reqwest::Client,
}

impl HttpCortex {
    pub fn client(base_url: String, http: reqwest::Client) -> Arc<dyn CortexClient> {
        let trimmed = base_url.trim_end_matches('/').to_string();
        if trimmed.is_empty() {
            Arc::new(DisabledCortex)
        } else {
            Arc::new(Self {
                base_url: trimmed,
                http,
            })
        }
    }
}

fn parse_output(body: &Value) -> Result<CortexOutput> {
    let data = body.get("data").unwrap_or(body);
    let status = match data["status"].as_str().unwrap_or("running") {
        "done" | "completed" => OutputStatus::Completed,
        "partial" => OutputStatus::Partial,
        "cancelled" => OutputStatus::Cancelled,
        "failed" | "error" => OutputStatus::Failed,
        _ => OutputStatus::Running,
    };
    let text = data["text"]
        .as_str()
        .or_else(|| data["content"].as_str())
        .unwrap_or("")
        .to_string();
    let error_code = data["error_code"].as_str().map(String::from);
    let error_message = data["error_message"]
        .as_str()
        .or_else(|| data["error"].as_str())
        .map(String::from);
    Ok(CortexOutput {
        status,
        text,
        error_code,
        error_message,
    })
}

impl CortexClient for HttpCortex {
    fn is_configured(&self) -> bool {
        true
    }
    fn upload_file<'a>(
        &'a self,
        owner: &'a str,
        filename: &'a str,
        content_type: &'a str,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(async move {
            let part = Part::bytes(bytes)
                .file_name(filename.to_string())
                .mime_str(content_type)
                .map_err(|_| Error::bad("invalid_content_type: Invalid file media type"))?;
            let form = Form::new()
                .text("app_id", "annotations")
                .text("temporary", "true")
                .part("file", part);
            let resp = self
                .http
                .post(format!("{}/files", self.base_url))
                .header("x-uuid", owner)
                .multipart(form)
                .send()
                .await
                .map_err(|_| Error::unavailable())?;
            if !resp.status().is_success() {
                return Err(Error::unavailable());
            }
            let body: Value = resp.json().await.map_err(|_| Error::unavailable())?;
            let data = body.get("data").unwrap_or(&body);
            data["file_id"]
                .as_str()
                .map(String::from)
                .ok_or_else(Error::unavailable)
        })
    }
    fn start_chat<'a>(
        &'a self,
        owner: &'a str,
        text: &'a str,
        file_ids: Vec<String>,
    ) -> BoxFuture<'a, Result<StartedChat>> {
        self.start_chat_observed(
            owner,
            text,
            file_ids,
            Arc::new(|_, _| Box::pin(async { Ok(()) })),
        )
    }
    fn start_chat_observed<'a>(
        &'a self,
        owner: &'a str,
        text: &'a str,
        file_ids: Vec<String>,
        accepted: AcceptanceObserver,
    ) -> BoxFuture<'a, Result<StartedChat>> {
        Box::pin(async move {
            let response = self
                .http
                .post(format!("{}/chats", self.base_url))
                .header("x-uuid", owner)
                .timeout(std::time::Duration::from_secs(300))
                .json(
                    &json!({"app_id":"annotations", "chat_origin":"web", "text":text,
                    "file_ids":file_ids, "temporary":true, "use_memory":false,
                    "thinking":false, "persona_id":Value::Null, "needs_web":false, "stream":true}),
                )
                .send()
                .await
                .map_err(|_| Error::unavailable())?;
            if !response.status().is_success() {
                return Err(Error::unavailable());
            }
            let mut stream = response.bytes_stream();
            let mut decoder = TemporaryStream::default();
            while let Some(chunk) = stream.next().await {
                let Ok(chunk) = chunk else { break };
                for event in decoder.push(&chunk)? {
                    if let Some((sid, oid)) = decoder.event(&event)? {
                        accepted(sid, oid).await?;
                    }
                    if decoder.terminal {
                        return decoder.finish();
                    }
                }
            }
            // A lost accepted stream is recovered by its known IDs, never by
            // replaying POST /chats. HTTP200 alone is not acceptance.
            decoder.finish()
        })
    }
    fn get_output<'a>(
        &'a self,
        owner: &'a str,
        session_id: &'a str,
        output_id: &'a str,
    ) -> BoxFuture<'a, Result<CortexOutput>> {
        Box::pin(async move {
            let resp = self
                .http
                .get(format!(
                    "{}/temporary/chats/{session_id}/outputs/{output_id}?app_id=annotations",
                    self.base_url
                ))
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| Error::unavailable())?;
            if !resp.status().is_success() {
                return Err(Error::unavailable());
            }
            let body: Value = resp.json().await.map_err(|_| Error::unavailable())?;
            parse_output(&body)
        })
    }
    fn cancel_output<'a>(
        &'a self,
        owner: &'a str,
        session_id: &'a str,
        output_id: &'a str,
    ) -> BoxFuture<'a, Result<CortexOutput>> {
        Box::pin(async move {
            let resp = self
                .http
                .patch(format!(
                    "{}/chats/{session_id}/outputs/{output_id}",
                    self.base_url
                ))
                .header("x-uuid", owner)
                .json(&json!({"status": "cancelled"}))
                .send()
                .await
                .map_err(|_| Error::unavailable())?;
            if resp.status() == StatusCode::CONFLICT {
                return self.get_output(owner, session_id, output_id).await;
            }
            if !resp.status().is_success() {
                return Err(Error::unavailable());
            }
            let body: Value = resp.json().await.map_err(|_| Error::unavailable())?;
            parse_output(&body)
        })
    }
    fn delete_file<'a>(&'a self, owner: &'a str, file_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let response = self
                .http
                .delete(format!(
                    "{}/temporary/files/{file_id}?app_id=annotations",
                    self.base_url
                ))
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| Error::unavailable())?;
            if response.status().is_success() || response.status() == StatusCode::NOT_FOUND {
                Ok(())
            } else {
                Err(Error::unavailable())
            }
        })
    }
    fn delete_chat<'a>(&'a self, owner: &'a str, session_id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let response = self
                .http
                .delete(format!(
                    "{}/temporary/chats/{session_id}?app_id=annotations",
                    self.base_url
                ))
                .header("x-uuid", owner)
                .send()
                .await
                .map_err(|_| Error::unavailable())?;
            if response.status().is_success() || response.status() == StatusCode::NOT_FOUND {
                Ok(())
            } else {
                Err(Error::unavailable())
            }
        })
    }
}

#[derive(Default)]
struct TemporaryStream {
    bytes: Vec<u8>,
    ids: Option<(String, String)>,
    text: String,
    terminal: bool,
    failed: bool,
}
impl TemporaryStream {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<String>> {
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > 256 * 1024 {
            return Err(Error::unavailable());
        }
        let mut events = Vec::new();
        while let Some(end) = self
            .bytes
            .windows(2)
            .position(|w| w == b"\n\n")
            .map(|p| (p, 2))
            .or_else(|| {
                self.bytes
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map(|p| (p, 4))
            })
        {
            let event = String::from_utf8(self.bytes.drain(..end.0).collect())
                .map_err(|_| Error::unavailable())?;
            self.bytes.drain(..end.1);
            events.push(event);
        }
        Ok(events)
    }
    fn event(&mut self, raw: &str) -> Result<Option<(String, String)>> {
        let mut name = "";
        let mut data = String::new();
        for line in raw.lines() {
            if let Some(value) = line.strip_prefix("event:") {
                name = value.trim();
            }
            if let Some(value) = line.strip_prefix("data:") {
                data.push_str(value.trim_start());
                data.push('\n');
            }
        }
        if data.is_empty() {
            return Ok(None);
        }
        let value: Value = serde_json::from_str(data.trim()).map_err(|_| Error::unavailable())?;
        let d = value.get("data").unwrap_or(&value);
        if name == "stage" && d["stage"] == "accept" && d["status"] == "started" {
            let (Some(sid), Some(oid)) = (d["session_id"].as_str(), d["output_id"].as_str()) else {
                return Ok(None);
            };
            uuid::Uuid::parse_str(sid).map_err(|_| Error::unavailable())?;
            uuid::Uuid::parse_str(oid).map_err(|_| Error::unavailable())?;
            let ids = (sid.to_owned(), oid.to_owned());
            if self.ids.as_ref().is_some_and(|previous| previous != &ids) {
                return Err(Error::unavailable());
            }
            if self.ids.is_none() {
                self.ids = Some(ids.clone());
                return Ok(Some(ids));
            }
        } else if name == "token" && self.ids.is_some() {
            if let Some(text) = d["text"].as_str() {
                self.text.push_str(text);
            }
            if self.text.len() > 2_000_000 {
                return Err(Error::unavailable());
            }
        } else if name == "done" && self.ids.is_some() {
            self.terminal = true;
        } else if name == "error" {
            self.failed = true;
            self.terminal = true;
        }
        // Thinking/tool events are intentionally never retained or displayed.
        Ok(None)
    }
    fn finish(&self) -> Result<StartedChat> {
        let (session_id, output_id) = self.ids.clone().ok_or_else(Error::unavailable)?;
        Ok(StartedChat {
            session_id,
            output_id,
            immediate_output: self.terminal.then(|| CortexOutput {
                status: if self.failed {
                    if self.text.is_empty() {
                        OutputStatus::Failed
                    } else {
                        OutputStatus::Partial
                    }
                } else {
                    OutputStatus::Completed
                },
                text: self.text.clone(),
                error_code: self.failed.then(|| "cortex_processing_failed".into()),
                error_message: self
                    .failed
                    .then(|| "Temporary note processing stopped".into()),
            }),
        })
    }
}

#[cfg(test)]
mod temporary_stream_tests {
    use super::*;
    const SID: &str = "019b07da-4870-7000-8000-000000000001";
    const OID: &str = "019b07da-4870-7000-8000-000000000002";
    fn accept() -> String {
        format!(
            "event: stage\r\ndata: {{\"data\":{{\"stage\":\"accept\",\"status\":\"started\",\"session_id\":\"{SID}\",\"output_id\":\"{OID}\"}}}}\r\n\r\n"
        )
    }
    #[test]
    fn fragmented_utf8_stream_keeps_only_public_answer_and_accepts_once() {
        let wire = format!(
            "{}event: thinking\ndata: {{\"data\":{{\"text\":\"private-not-answer\"}}}}\n\nevent: token\ndata: {{\"data\":{{\"text\":\"สวัสดี\"}}}}\n\nevent: done\ndata: {{\"data\":{{}}}}\n\n",
            accept()
        );
        let mut parser = TemporaryStream::default();
        let mut accepted = 0;
        for chunk in wire.as_bytes().chunks(3) {
            for event in parser.push(chunk).unwrap() {
                if parser.event(&event).unwrap().is_some() {
                    accepted += 1;
                }
            }
        }
        let result = parser.finish().unwrap();
        assert_eq!(accepted, 1);
        let output = result.immediate_output.unwrap();
        assert_eq!(output.status, OutputStatus::Completed);
        assert_eq!(output.text, "สวัสดี");
    }
    #[test]
    fn accepted_lost_stream_returns_ids_for_recovery_without_an_answer_claim() {
        let mut parser = TemporaryStream::default();
        for event in parser.push(accept().as_bytes()).unwrap() {
            assert!(parser.event(&event).unwrap().is_some());
        }
        let result = parser.finish().unwrap();
        assert_eq!(result.session_id, SID);
        assert_eq!(result.output_id, OID);
        assert!(result.immediate_output.is_none());
    }
    #[test]
    fn readiness_without_acceptance_never_creates_recoverable_ids() {
        let mut parser = TemporaryStream::default();
        parser
            .event("event: stage\ndata: {\"data\":{\"stage\":\"model\",\"status\":\"ready\"}}")
            .unwrap();
        assert!(parser.finish().is_err());
    }
    #[test]
    fn public_tokens_before_failure_become_partial() {
        let mut parser = TemporaryStream::default();
        for event in parser.push(accept().as_bytes()).unwrap() {
            parser.event(&event).unwrap();
        }
        parser
            .event("event: token\ndata: {\"data\":{\"text\":\"A useful partial answer\"}}")
            .unwrap();
        parser
            .event("event: error\ndata: {\"data\":{\"error_number\":1042}}")
            .unwrap();
        let out = parser.finish().unwrap().immediate_output.unwrap();
        assert_eq!(out.status, OutputStatus::Partial);
        assert_eq!(out.text, "A useful partial answer");
    }
}
