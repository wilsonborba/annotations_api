//! Deterministic Stage 2 normalization (dates, titles, 1-level subtasks) and
//! Stage 3 closed-catalog semantic entity linking via Cortex -> Hippocampus (Topology B)
//! with automatic pure-Rust lexical fallback.

use crate::dal::cortex::CortexClient;
use chrono::{Datelike, Days, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Mutex, OnceLock},
};

const AUTO_ATTACH_THRESHOLD: f64 = 0.72;
const AUTO_ATTACH_MARGIN: f64 = 0.08;
const CANDIDATE_MIN_SCORE: f64 = 0.55;
const MAX_CACHE_ENTRIES: usize = 4096;

static VECTOR_CACHE: OnceLock<Mutex<HashMap<String, Vec<f64>>>> = OnceLock::new();

fn vector_cache() -> &'static Mutex<HashMap<String, Vec<f64>>> {
    VECTOR_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CatalogWorkspace {
    pub id: String,
    #[serde(default)]
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CatalogProject {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub workspace_name: String,
    pub name: String,
    #[serde(default)]
    pub key_prefix: Option<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CatalogListGroup {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub workspace_name: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CatalogList {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub workspace_name: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub list_group_id: Option<String>,
    #[serde(default)]
    pub list_group_name: Option<String>,
    pub name: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CatalogRole {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CatalogGoal {
    pub id: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub user_role_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub horizon: Option<String>,
    #[serde(default)]
    pub horizon_key: Option<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CatalogParentTask {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub workspace_name: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub list_id: Option<String>,
    #[serde(default)]
    pub list_name: Option<String>,
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AiCatalogSnapshot {
    #[serde(default)]
    pub workspaces: Vec<CatalogWorkspace>,
    #[serde(default)]
    pub projects: Vec<CatalogProject>,
    #[serde(default)]
    pub list_groups: Vec<CatalogListGroup>,
    #[serde(default)]
    pub lists: Vec<CatalogList>,
    #[serde(default)]
    pub roles: Vec<CatalogRole>,
    #[serde(default)]
    pub goals: Vec<CatalogGoal>,
    #[serde(default)]
    pub parent_tasks: Vec<CatalogParentTask>,
}

impl AiCatalogSnapshot {
    pub fn from_value(v: &Value) -> Self {
        serde_json::from_value(v.clone()).unwrap_or_default()
    }

    pub fn is_empty(&self) -> bool {
        self.workspaces.is_empty()
            && self.projects.is_empty()
            && self.list_groups.is_empty()
            && self.lists.is_empty()
            && self.roles.is_empty()
            && self.goals.is_empty()
            && self.parent_tasks.is_empty()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkCandidate {
    pub entity_type: &'static str,
    pub entity_id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breadcrumb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub list_id: Option<String>,
    pub score: f64,
}

/// Deterministic Stage 2 date phrase resolver (ISO, DD/MM/YYYY, EN/PT/TH relative dates & weekdays).
pub fn resolve_date_phrase(raw: &str, today: NaiveDate) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Exact ISO YYYY-MM-DD (or embedded YYYY-MM-DD)
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Some(d.format("%Y-%m-%d").to_string());
    }
    if let Some(iso) = find_embedded_iso_date(trimmed) {
        return Some(iso);
    }

    // 2. DD/MM/YYYY or DD-MM-YYYY
    for fmt in ["%d/%m/%Y", "%d-%m-%Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(trimmed, fmt) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }

    let lower = trimmed.to_lowercase();
    // 3. Relative day tokens (EN / PT / TH)
    if lower == "today" || lower == "hoje" || lower.contains("วันนี้") {
        return Some(today.format("%Y-%m-%d").to_string());
    }
    if lower == "tomorrow"
        || lower == "amanhã"
        || lower == "amanha"
        || lower.contains("พรุ่งนี้")
    {
        return today
            .checked_add_days(Days::new(1))
            .map(|d| d.format("%Y-%m-%d").to_string());
    }
    if lower.contains("day after tomorrow")
        || lower.contains("depois de amanhã")
        || lower.contains("depois de amanha")
        || lower.contains("มะรืน")
    {
        return today
            .checked_add_days(Days::new(2))
            .map(|d| d.format("%Y-%m-%d").to_string());
    }
    if lower.contains("next week")
        || lower.contains("próxima semana")
        || lower.contains("proxima semana")
        || lower.contains("semana que vem")
        || lower.contains("สัปดาห์หน้า")
    {
        return today
            .checked_add_days(Days::new(7))
            .map(|d| d.format("%Y-%m-%d").to_string());
    }

    // 4. "in N days" / "em N dias" / "อีก N วัน"
    if let Some(n) = extract_relative_days(&lower) {
        return today
            .checked_add_days(Days::new(n))
            .map(|d| d.format("%Y-%m-%d").to_string());
    }

    // 5. Weekday names (EN / PT) -> next upcoming occurrence
    let weekday = if lower.contains("monday") || lower.contains("segunda") {
        Some(Weekday::Mon)
    } else if lower.contains("tuesday") || lower.contains("terça") || lower.contains("terca") {
        Some(Weekday::Tue)
    } else if lower.contains("wednesday") || lower.contains("quarta") {
        Some(Weekday::Wed)
    } else if lower.contains("thursday") || lower.contains("quinta") {
        Some(Weekday::Thu)
    } else if lower.contains("friday") || lower.contains("sexta") {
        Some(Weekday::Fri)
    } else if lower.contains("saturday") || lower.contains("sábado") || lower.contains("sabado") {
        Some(Weekday::Sat)
    } else if lower.contains("sunday") || lower.contains("domingo") {
        Some(Weekday::Sun)
    } else {
        None
    };

    if let Some(target_wd) = weekday {
        let cur = today.weekday().num_days_from_monday() as i64;
        let dst = target_wd.num_days_from_monday() as i64;
        let mut delta = (dst - cur).rem_euclid(7);
        if delta == 0 || lower.contains("next ") || lower.contains("próxim") || lower.contains("proxim")
        {
            if delta == 0 {
                delta = 7;
            }
        }
        return today
            .checked_add_days(Days::new(delta as u64))
            .map(|d| d.format("%Y-%m-%d").to_string());
    }

    None
}

fn find_embedded_iso_date(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    for i in 0..=bytes.len() - 10 {
        if bytes[i + 4] == b'-'
            && bytes[i + 7] == b'-'
            && bytes[i..i + 4].iter().all(u8::is_ascii_digit)
            && bytes[i + 5..i + 7].iter().all(u8::is_ascii_digit)
            && bytes[i + 8..i + 10].iter().all(u8::is_ascii_digit)
            && let Ok(cand) = std::str::from_utf8(&bytes[i..i + 10])
            && NaiveDate::parse_from_str(cand, "%Y-%m-%d").is_ok()
        {
            return Some(cand.to_owned());
        }
    }
    None
}

fn extract_relative_days(lower: &str) -> Option<u64> {
    let is_days_phrase = lower.contains("day") || lower.contains("dia") || lower.contains("วัน");
    if !is_days_phrase {
        return None;
    }
    let digits: String = lower.chars().filter(|c| c.is_ascii_digit()).collect();
    let n = digits.parse::<u64>().ok()?;
    (1..=365).contains(&n).then_some(n)
}

/// Normalize concise title (<= 96 chars) and move overflow context into description cleanly.
pub fn normalize_title_and_description(
    raw_title: &str,
    raw_desc: Option<&str>,
) -> (String, Option<String>) {
    let clean_title = raw_title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut desc = raw_desc
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if clean_title.chars().count() <= 96 {
        return (clean_title, desc);
    }

    // Split on first sentence or colon boundary if reasonable
    let chars: Vec<char> = clean_title.chars().collect();
    let mut split_at = 88.min(chars.len());
    for (idx, &ch) in chars.iter().enumerate().take(96) {
        if idx >= 20 && matches!(ch, '.' | ':' | ';' | '\n') {
            split_at = idx;
            break;
        }
    }
    if split_at == 88 {
        while split_at > 24 && !chars[split_at].is_whitespace() {
            split_at -= 1;
        }
    }
    let head: String = chars[..split_at].iter().collect::<String>().trim().to_owned();
    let tail: String = chars[split_at..]
        .iter()
        .collect::<String>()
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '.' | ':' | ';' | '-'))
        .trim()
        .to_owned();

    if !tail.is_empty() {
        desc = match desc {
            Some(existing) if !existing.contains(&tail) => Some(format!("{tail}\n{existing}")),
            Some(existing) => Some(existing),
            None => Some(tail),
        };
    }
    (if head.is_empty() { clean_title } else { head }, desc)
}

struct CatalogEntry {
    cache_key: String,
    entity_type: &'static str,
    entity_id: String,
    label: String,
    breadcrumb: Option<String>,
    workspace_id: Option<String>,
    project_id: Option<String>,
    list_id: Option<String>,
    list_group_id: Option<String>,
    document_text: String,
    lexical_name: String,
}

fn build_catalog_entries(catalog: &AiCatalogSnapshot) -> Vec<CatalogEntry> {
    let mut entries = Vec::new();
    for ws in &catalog.workspaces {
        // Skip generic default inbox noise from overpowering specific containers, still index it.
        entries.push(CatalogEntry {
            cache_key: format!("workspace:{}:{}", ws.id, ws.updated_at),
            entity_type: "workspace",
            entity_id: ws.id.clone(),
            label: ws.name.clone(),
            breadcrumb: None,
            workspace_id: Some(ws.id.clone()),
            project_id: None,
            list_id: None,
            list_group_id: None,
            document_text: format!("Workspace: {} ({})", ws.name, ws.kind),
            lexical_name: ws.name.clone(),
        });
    }
    for p in &catalog.projects {
        let prefix = p
            .key_prefix
            .as_deref()
            .map(|k| format!(" [{k}]"))
            .unwrap_or_default();
        entries.push(CatalogEntry {
            cache_key: format!("project:{}:{}", p.id, p.updated_at),
            entity_type: "project",
            entity_id: p.id.clone(),
            label: p.name.clone(),
            breadcrumb: Some(p.workspace_name.clone()),
            workspace_id: Some(p.workspace_id.clone()),
            project_id: Some(p.id.clone()),
            list_id: None,
            list_group_id: None,
            document_text: format!(
                "Project: {}{} in workspace {}",
                p.name, prefix, p.workspace_name
            ),
            lexical_name: p.name.clone(),
        });
    }
    for g in &catalog.list_groups {
        entries.push(CatalogEntry {
            cache_key: format!("list_group:{}:{}", g.id, g.updated_at),
            entity_type: "list_group",
            entity_id: g.id.clone(),
            label: g.name.clone(),
            breadcrumb: Some(g.workspace_name.clone()),
            workspace_id: Some(g.workspace_id.clone()),
            project_id: g.project_id.clone(),
            list_id: None,
            list_group_id: Some(g.id.clone()),
            document_text: format!("List group: {} in workspace {}", g.name, g.workspace_name),
            lexical_name: g.name.clone(),
        });
    }
    for l in &catalog.lists {
        let crumb = match (&l.project_name, &l.list_group_name) {
            (Some(pn), Some(gn)) => format!("{} > {} > {}", l.workspace_name, pn, gn),
            (Some(pn), None) => format!("{} > {}", l.workspace_name, pn),
            (None, Some(gn)) => format!("{} > {}", l.workspace_name, gn),
            (None, None) => l.workspace_name.clone(),
        };
        entries.push(CatalogEntry {
            cache_key: format!("list:{}:{}", l.id, l.updated_at),
            entity_type: "list",
            entity_id: l.id.clone(),
            label: l.name.clone(),
            breadcrumb: Some(crumb.clone()),
            workspace_id: Some(l.workspace_id.clone()),
            project_id: l.project_id.clone(),
            list_id: Some(l.id.clone()),
            list_group_id: l.list_group_id.clone(),
            document_text: format!("List: {} in {}", l.name, crumb),
            lexical_name: l.name.clone(),
        });
    }
    for r in &catalog.roles {
        let desc = r.description.as_deref().unwrap_or("");
        entries.push(CatalogEntry {
            cache_key: format!("role:{}:{}", r.id, r.created_at),
            entity_type: "role",
            entity_id: r.id.clone(),
            label: r.name.clone(),
            breadcrumb: None,
            workspace_id: None,
            project_id: None,
            list_id: None,
            list_group_id: None,
            document_text: if desc.is_empty() {
                format!("Role: {}", r.name)
            } else {
                format!("Role: {} | {}", r.name, desc)
            },
            lexical_name: r.name.clone(),
        });
    }
    for g in &catalog.goals {
        let hz = g.horizon_key.as_deref().or(g.horizon.as_deref()).unwrap_or("");
        entries.push(CatalogEntry {
            cache_key: format!("goal:{}:{}", g.id, g.updated_at),
            entity_type: "goal",
            entity_id: g.id.clone(),
            label: g.title.clone(),
            breadcrumb: (!hz.is_empty()).then(|| hz.to_owned()),
            workspace_id: g.workspace_id.clone(),
            project_id: None,
            list_id: None,
            list_group_id: None,
            document_text: if hz.is_empty() {
                format!("Goal: {}", g.title)
            } else {
                format!("Goal: {} ({})", g.title, hz)
            },
            lexical_name: g.title.clone(),
        });
    }
    for pt in &catalog.parent_tasks {
        let crumb = match (&pt.project_name, &pt.list_name) {
            (Some(pn), Some(ln)) => format!("{} > {} > {}", pt.workspace_name, pn, ln),
            (Some(pn), None) => format!("{} > {}", pt.workspace_name, pn),
            (None, Some(ln)) => format!("{} > {}", pt.workspace_name, ln),
            (None, None) => pt.workspace_name.clone(),
        };
        entries.push(CatalogEntry {
            cache_key: format!("parent_task:{}:{}", pt.id, pt.updated_at),
            entity_type: "parent_task",
            entity_id: pt.id.clone(),
            label: pt.title.clone(),
            breadcrumb: Some(crumb.clone()),
            workspace_id: Some(pt.workspace_id.clone()),
            project_id: pt.project_id.clone(),
            list_id: pt.list_id.clone(),
            list_group_id: None,
            document_text: format!("Parent task: {} in {}", pt.title, crumb),
            lexical_name: pt.title.clone(),
        });
    }
    entries
}

fn normalize_tokens(s: &str) -> BTreeSet<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| tok.chars().count() >= 2)
        .map(str::to_owned)
        .collect()
}

fn char_trigrams(s: &str) -> BTreeSet<String> {
    let chars: Vec<char> = s
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect();
    if chars.len() < 3 {
        return BTreeSet::new();
    }
    chars
        .windows(3)
        .map(|w| w.iter().collect::<String>())
        .collect()
}

pub fn lexical_similarity(query: &str, candidate_name: &str, candidate_doc: &str) -> f64 {
    let q_low = query.to_lowercase();
    let name_low = candidate_name.trim().to_lowercase();
    if name_low.is_empty() {
        return 0.0;
    }

    // Exact whole-phrase match in query (excluding generic 1-word "tasks" inbox unless exact)
    let exact_hit = name_low.chars().count() >= 3 && contains_word_phrase(&q_low, &name_low);

    let q_toks = normalize_tokens(&q_low);
    let n_toks = normalize_tokens(&name_low);
    let d_toks = normalize_tokens(candidate_doc);

    let name_overlap = if !n_toks.is_empty() && !q_toks.is_empty() {
        let hit = n_toks.intersection(&q_toks).count() as f64;
        hit / (n_toks.len() as f64)
    } else {
        0.0
    };

    let doc_jaccard = if !d_toks.is_empty() && !q_toks.is_empty() {
        let inter = d_toks.intersection(&q_toks).count() as f64;
        let union = d_toks.union(&q_toks).count() as f64;
        if union > 0.0 { inter / union } else { 0.0 }
    } else {
        0.0
    };

    let q_tri = char_trigrams(&q_low);
    let n_tri = char_trigrams(&name_low);
    let tri_recall = if !n_tri.is_empty() && !q_tri.is_empty() {
        let inter = n_tri.intersection(&q_tri).count() as f64;
        inter / (n_tri.len() as f64)
    } else {
        0.0
    };

    let base = (0.55 * name_overlap + 0.25 * tri_recall + 0.20 * doc_jaccard).clamp(0.0, 1.0);
    if exact_hit {
        (base.max(0.78) + 0.12).min(0.98)
    } else {
        base
    }
}

fn contains_word_phrase(haystack: &str, needle: &str) -> bool {
    let mut start = 0usize;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let before_ok = haystack[..abs]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_idx = abs + needle.len();
        let after_ok = haystack[after_idx..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

fn cosine_similarity(a: &[f64], b: &[f64]) -> f64 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= 1e-12 {
        0.0
    } else {
        (dot / denom).clamp(0.0, 1.0)
    }
}

async fn resolve_catalog_vectors(
    cortex: &dyn CortexClient,
    owner: &str,
    entries: &[CatalogEntry],
) -> Option<Vec<Vec<f64>>> {
    if entries.is_empty() {
        return Some(Vec::new());
    }
    let mut cached: Vec<Option<Vec<f64>>> = vec![None; entries.len()];
    let mut missing_indices = Vec::new();
    let mut missing_texts = Vec::new();

    if let Ok(guard) = vector_cache().lock() {
        for (i, e) in entries.iter().enumerate() {
            if let Some(v) = guard.get(&e.cache_key) {
                cached[i] = Some(v.clone());
            } else {
                missing_indices.push(i);
                missing_texts.push(e.document_text.clone());
            }
        }
    }

    if !missing_texts.is_empty() {
        // Embed in chunks of 64 via Cortex -> Hippocampus (Topology B).
        let mut fetched_all = Vec::with_capacity(missing_texts.len());
        for chunk in missing_texts.chunks(64) {
            let batch = cortex
                .embed_texts(owner, chunk.to_vec(), "document")
                .await
                .ok()?;
            fetched_all.extend(batch);
        }
        if fetched_all.len() != missing_indices.len() {
            return None;
        }
        if let Ok(mut guard) = vector_cache().lock() {
            if guard.len() + fetched_all.len() > MAX_CACHE_ENTRIES {
                guard.clear();
            }
            for (&idx, vec) in missing_indices.iter().zip(fetched_all.iter()) {
                guard.insert(entries[idx].cache_key.clone(), vec.clone());
                cached[idx] = Some(vec.clone());
            }
        }
    }

    cached.into_iter().collect()
}

/// Stage 3: Enrich normalized draft items with closed-catalog links and top-3 candidates.
/// Never invents IDs, never creates new containers/roles/goals, and NEVER auto-attaches parent tasks (4B).
pub async fn link_items_to_catalog(
    cortex: &dyn CortexClient,
    owner: &str,
    catalog: &AiCatalogSnapshot,
    items: &mut [Value],
    context_keywords_per_item: &[Vec<String>],
) {
    if catalog.is_empty() || items.is_empty() {
        return;
    }

    let entries = build_catalog_entries(catalog);
    if entries.is_empty() {
        return;
    }

    let queries: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
            let desc = item.get("description").and_then(Value::as_str).unwrap_or("");
            let kw = context_keywords_per_item
                .get(i)
                .map(|v| v.join(" "))
                .unwrap_or_default();
            let sub_titles = item
                .get("subtasks")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| s.get("title").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            format!("{title} {desc} {kw} {sub_titles}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();

    // Try Topology B semantic vectors; gracefully fall back to pure-Rust lexical scoring if unavailable.
    let semantic_pair = match resolve_catalog_vectors(cortex, owner, &entries).await {
        Some(cat_vecs) => match cortex.embed_texts(owner, queries.clone(), "query").await {
            Ok(q_vecs) if q_vecs.len() == queries.len() => Some((q_vecs, cat_vecs)),
            _ => None,
        },
        None => None,
    };

    for (idx, item_val) in items.iter_mut().enumerate() {
        let Some(obj) = item_val.as_object_mut() else {
            continue;
        };
        let query = &queries[idx];

        let mut scored: Vec<(&CatalogEntry, f64)> = entries
            .iter()
            .enumerate()
            .map(|(e_idx, entry)| {
                let lex = lexical_similarity(query, &entry.lexical_name, &entry.document_text);
                let raw = match &semantic_pair {
                    Some((q_vecs, cat_vecs)) => {
                        let cos = cosine_similarity(&q_vecs[idx], &cat_vecs[e_idx]);
                        let hybrid = (0.70 * cos + 0.30 * lex).clamp(0.0, 1.0);
                        if lex >= 0.85 {
                            (hybrid + 0.10).min(0.99)
                        } else {
                            hybrid
                        }
                    }
                    None => lex,
                };
                // Round to 3 decimal places for clean deterministic JSON.
                let rounded = (raw * 1000.0).round() / 1000.0;
                (entry, rounded)
            })
            .collect();

        scored.sort_by(|a, b| b.1.total_cmp(&a.1));

        let mut candidates: Vec<LinkCandidate> = Vec::new();
        let mut best_confidence: Option<f64> = None;
        let mut reasons: Vec<String> = Vec::new();

        // 1. Container resolution (lists > projects > list_groups > workspaces)
        let mut containers: Vec<(&CatalogEntry, f64)> = scored
            .iter()
            .copied()
            .filter(|(e, s)| {
                *s >= CANDIDATE_MIN_SCORE
                    && matches!(e.entity_type, "list" | "project" | "list_group" | "workspace")
                    // Avoid auto-matching generic "Tasks" inbox list purely by the word "task".
                    && !(e.entity_type == "list" && e.label.eq_ignore_ascii_case("Tasks") && *s < 0.92)
            })
            .collect();
        // Slight specificity tie-break when within 0.02
        containers.sort_by(|a, b| {
            let rank = |t: &str| match t {
                "list" => 3,
                "project" => 2,
                "list_group" => 1,
                _ => 0,
            };
            if (b.1 - a.1).abs() <= 0.02 {
                rank(b.0.entity_type).cmp(&rank(a.0.entity_type))
            } else {
                b.1.total_cmp(&a.1)
            }
        });

        if let Some((top, top_score)) = containers.first().copied() {
            let second_score = containers.get(1).map(|(_, s)| *s).unwrap_or(0.0);
            let passes_gate = top_score >= AUTO_ATTACH_THRESHOLD
                && (containers.len() == 1 || (top_score - second_score) >= AUTO_ATTACH_MARGIN);
            best_confidence = Some(best_confidence.map_or(top_score, |c| c.max(top_score)));

            if passes_gate {
                if let Some(ws) = &top.workspace_id {
                    obj.insert("target_workspace_id".into(), Value::String(ws.clone()));
                }
                if let Some(pid) = &top.project_id {
                    obj.insert("target_project_id".into(), Value::String(pid.clone()));
                }
                if let Some(lid) = &top.list_id {
                    obj.insert("target_list_id".into(), Value::String(lid.clone()));
                }
                if let Some(gid) = &top.list_group_id {
                    obj.insert("target_list_group_id".into(), Value::String(gid.clone()));
                }
                reasons.push(format!(
                    "Matched existing {} '{}' ({}%)",
                    top.entity_type,
                    top.label,
                    (top_score * 100.0).round() as i64
                ));
            }
            for (c, s) in containers.iter().take(3) {
                candidates.push(to_candidate(c, *s));
            }
        }

        // 2. Roles (2A)
        let roles: Vec<(&CatalogEntry, f64)> = scored
            .iter()
            .copied()
            .filter(|(e, s)| e.entity_type == "role" && *s >= CANDIDATE_MIN_SCORE)
            .collect();
        if let Some((top, top_score)) = roles.first().copied() {
            let second_score = roles.get(1).map(|(_, s)| *s).unwrap_or(0.0);
            let passes_gate = top_score >= AUTO_ATTACH_THRESHOLD
                && (roles.len() == 1 || (top_score - second_score) >= AUTO_ATTACH_MARGIN);
            best_confidence = Some(best_confidence.map_or(top_score, |c| c.max(top_score)));
            if passes_gate {
                obj.insert("role_ids".into(), json!([top.entity_id]));
                reasons.push(format!(
                    "Role '{}' ({}%)",
                    top.label,
                    (top_score * 100.0).round() as i64
                ));
            }
            for (c, s) in roles.iter().take(3) {
                candidates.push(to_candidate(c, *s));
            }
        }

        // 3. Goals (2A)
        let goals: Vec<(&CatalogEntry, f64)> = scored
            .iter()
            .copied()
            .filter(|(e, s)| e.entity_type == "goal" && *s >= CANDIDATE_MIN_SCORE)
            .collect();
        if let Some((top, top_score)) = goals.first().copied() {
            let second_score = goals.get(1).map(|(_, s)| *s).unwrap_or(0.0);
            let passes_gate = top_score >= AUTO_ATTACH_THRESHOLD
                && (goals.len() == 1 || (top_score - second_score) >= AUTO_ATTACH_MARGIN);
            best_confidence = Some(best_confidence.map_or(top_score, |c| c.max(top_score)));
            if passes_gate {
                obj.insert("goal_ids".into(), json!([top.entity_id]));
                reasons.push(format!(
                    "Goal '{}' ({}%)",
                    top.label,
                    (top_score * 100.0).round() as i64
                ));
            }
            for (c, s) in goals.iter().take(3) {
                candidates.push(to_candidate(c, *s));
            }
        }

        // 4. Open Parent Tasks (4B): top-3 semantic suggestions ONLY, NEVER auto-attached!
        let parents: Vec<(&CatalogEntry, f64)> = scored
            .iter()
            .copied()
            .filter(|(e, s)| e.entity_type == "parent_task" && *s >= CANDIDATE_MIN_SCORE)
            .collect();
        for (c, s) in parents.iter().take(3) {
            best_confidence = Some(best_confidence.map_or(*s, |cur| cur.max(*s)));
            candidates.push(to_candidate(c, *s));
        }

        if let Some(conf) = best_confidence {
            obj.insert("link_confidence".into(), json!(conf));
        }
        if !reasons.is_empty() {
            obj.insert("link_reason".into(), Value::String(reasons.join("; ")));
        } else if !candidates.is_empty() {
            obj.insert(
                "link_reason".into(),
                Value::String(format!(
                    "Suggested {} matching catalog option(s)",
                    candidates.len()
                )),
            );
        }
        if !candidates.is_empty() {
            obj.insert("link_candidates".into(), json!(candidates));
        }
    }
}

fn to_candidate(entry: &CatalogEntry, score: f64) -> LinkCandidate {
    LinkCandidate {
        entity_type: entry.entity_type,
        entity_id: entry.entity_id.clone(),
        label: entry.label.clone(),
        breadcrumb: entry.breadcrumb.clone(),
        workspace_id: entry.workspace_id.clone(),
        project_id: entry.project_id.clone(),
        list_id: entry.list_id.clone(),
        score,
    }
}

/// Sanitize a single extracted 1-level subtask JSON object.
pub fn sanitize_subtask(entry: &Value, today: NaiveDate) -> Option<Value> {
    let raw_title = entry.get("title").and_then(Value::as_str)?.trim();
    if raw_title.is_empty() || raw_title.chars().any(char::is_control) {
        return None;
    }
    let (title, desc) = normalize_title_and_description(
        raw_title,
        entry.get("description").and_then(Value::as_str),
    );
    let mut map = Map::new();
    map.insert("title".into(), Value::String(title));
    if let Some(d) = desc {
        map.insert("description".into(), Value::String(d));
    }
    let due = entry
        .get("suggested_due_date")
        .or_else(|| entry.get("date_phrase"))
        .and_then(Value::as_str)
        .and_then(|s| resolve_date_phrase(s, today));
    if let Some(d) = due {
        map.insert("suggested_due_date".into(), Value::String(d));
    }
    if let Some(p) = entry.get("priority").and_then(Value::as_i64) {
        let clamped = p.clamp(1, 4) as i32;
        map.insert("priority".into(), json!(clamped));
    }
    Some(Value::Object(map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dal::cortex::DisabledCortex;

    #[test]
    fn resolves_iso_dmy_and_multilingual_relative_dates() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap(); // Tuesday
        assert_eq!(
            resolve_date_phrase("2027-01-15", today).as_deref(),
            Some("2027-01-15")
        );
        assert_eq!(
            resolve_date_phrase("15/01/2027", today).as_deref(),
            Some("2027-01-15")
        );
        assert_eq!(
            resolve_date_phrase("tomorrow", today).as_deref(),
            Some("2026-12-30")
        );
        assert_eq!(
            resolve_date_phrase("amanhã", today).as_deref(),
            Some("2026-12-30")
        );
        assert_eq!(
            resolve_date_phrase("พรุ่งนี้", today).as_deref(),
            Some("2026-12-30")
        );
        assert_eq!(
            resolve_date_phrase("in 3 days", today).as_deref(),
            Some("2027-01-01")
        );
        assert_eq!(
            resolve_date_phrase("Friday", today).as_deref(),
            Some("2027-01-01")
        );
    }

    #[tokio::test]
    async fn lexical_fallback_auto_attaches_exact_list_and_never_auto_attaches_parent() {
        let catalog = AiCatalogSnapshot {
            workspaces: vec![CatalogWorkspace {
                id: "ws-personal".into(),
                slug: "personal".into(),
                name: "Personal".into(),
                kind: "personal".into(),
                updated_at: "2026-12-29".into(),
            }],
            projects: vec![CatalogProject {
                id: "proj-finance".into(),
                workspace_id: "ws-personal".into(),
                workspace_name: "Personal".into(),
                name: "Finance".into(),
                key_prefix: Some("FIN".into()),
                updated_at: "2026-12-29".into(),
            }],
            list_groups: vec![],
            lists: vec![CatalogList {
                id: "list-bills".into(),
                workspace_id: "ws-personal".into(),
                workspace_name: "Personal".into(),
                project_id: Some("proj-finance".into()),
                project_name: Some("Finance".into()),
                list_group_id: None,
                list_group_name: None,
                name: "Monthly Bills".into(),
                updated_at: "2026-12-29".into(),
            }],
            roles: vec![CatalogRole {
                id: "role-husband".into(),
                name: "Husband".into(),
                description: Some("Family and home finance".into()),
                created_at: "2026-12-29".into(),
            }],
            goals: vec![CatalogGoal {
                id: "goal-budget".into(),
                workspace_id: Some("ws-personal".into()),
                user_role_id: Some("role-husband".into()),
                title: "Zero Late Monthly Bills".into(),
                horizon: Some("year".into()),
                horizon_key: Some("2026".into()),
                updated_at: "2026-12-29".into(),
            }],
            parent_tasks: vec![CatalogParentTask {
                id: "task-pay-bills".into(),
                workspace_id: "ws-personal".into(),
                workspace_name: "Personal".into(),
                project_id: Some("proj-finance".into()),
                project_name: Some("Finance".into()),
                list_id: Some("list-bills".into()),
                list_name: Some("Monthly Bills".into()),
                title: "Pay bills".into(),
                status: "todo".into(),
                updated_at: "2026-12-29".into(),
            }],
        };

        let mut items = vec![json!({
            "title": "Pay bills for electricity in Monthly Bills",
            "description": "Husband home budget"
        })];
        link_items_to_catalog(
            &DisabledCortex,
            "user-1",
            &catalog,
            &mut items,
            &[vec!["Monthly Bills".into(), "Husband".into()]],
        )
        .await;

        let obj = items[0].as_object().unwrap();
        // List auto-attached and inherited workspace + project!
        assert_eq!(obj.get("target_workspace_id").and_then(Value::as_str), Some("ws-personal"));
        assert_eq!(obj.get("target_project_id").and_then(Value::as_str), Some("proj-finance"));
        assert_eq!(obj.get("target_list_id").and_then(Value::as_str), Some("list-bills"));
        // Role auto-attached!
        assert_eq!(obj.get("role_ids"), Some(&json!(["role-husband"])));
        // Rule 4B: parent task NEVER auto-attached, only surfaced in link_candidates!
        assert!(obj.get("target_parent_task_id").is_none());
        let cands = obj.get("link_candidates").and_then(Value::as_array).unwrap();
        assert!(cands.iter().any(|c| c["entity_type"] == "parent_task" && c["entity_id"] == "task-pay-bills"));
    }
}
