use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::AppHandle;
use walkdir::WalkDir;

use crate::api_server;
use crate::commands;

const DEFAULT_MAX_CONTEXT_CHARS: usize = 204_800;
const RESPONSE_RESERVE_FRAC: f64 = 0.15;
const INDEX_BUDGET_FRAC: f64 = 0.05;
const PAGE_BUDGET_FRAC: f64 = 0.5;
const PER_PAGE_FRAC: f64 = 0.3;
const PER_PAGE_FLOOR: usize = 5_000;
const MAX_GRAPH_RESULTS_PER_HIT: usize = 3;
const MIN_GRAPH_RELEVANCE: f64 = 2.0;
const DEFAULT_HISTORY_MESSAGES: usize = 10;
const HTTP_TIMEOUT_SECS: u64 = 30 * 60;
const CHAT_SEARCH_RESULTS: usize = 24;
const LONG_PAGE_SNIPPET_CHARS: usize = 2_400;
const LONG_PAGE_MAX_SNIPPETS: usize = 4;
const AARON_CHAT_MODE_WIKI: &str = "wiki";
const AARON_CHAT_MODE_REFERENCE: &str = "reference";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AaronChatRequest {
    pub message: String,
    #[serde(default)]
    pub history: Vec<AaronHistoryMessage>,
    pub use_web_search: Option<bool>,
    pub use_any_txt_search: Option<bool>,
    pub max_history_messages: Option<usize>,
    pub include_debug: Option<bool>,
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AaronHistoryMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AaronChatReference {
    pub title: String,
    pub path: String,
    pub kind: String,
}

#[derive(Debug, Clone)]
struct AaronChatPage {
    title: String,
    path: String,
    content: String,
}

#[derive(Debug, Clone)]
struct AaronContextBudget {
    index_budget: usize,
    page_budget: usize,
    max_page_size: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AaronLlmConfig {
    provider: String,
    api_key: String,
    model: String,
    ollama_url: String,
    custom_endpoint: String,
    azure_api_version: Option<String>,
    max_context_size: Option<usize>,
    api_mode: Option<String>,
}

#[derive(Debug, Clone)]
struct AaronPromptBundle {
    mode: String,
    system_prompt: String,
    retrieval_queries: Vec<String>,
    relevant_pages: Vec<AaronChatPage>,
    references: Vec<AaronChatReference>,
    reference_context: String,
    page_list: String,
}

#[derive(Debug, Clone)]
struct AaronGraphNode {
    id: String,
    title: String,
    node_type: String,
    path: String,
    sources: Vec<String>,
    out_links: BTreeSet<String>,
    in_links: BTreeSet<String>,
}

#[derive(Debug, Clone)]
struct AaronGraph {
    nodes: BTreeMap<String, AaronGraphNode>,
}

#[derive(Debug, Clone, Serialize)]
struct AaronOpenAiMessage {
    role: String,
    content: String,
}

pub fn handle_aaron_chat(
    app: &AppHandle,
    project_id: &str,
    body: &str,
) -> Result<Value, (u16, String)> {
    let project = api_server::resolve_project(app, project_id).map_err(|e| (404, e))?;
    let req: AaronChatRequest =
        serde_json::from_str(body).map_err(|e| (400, format!("Invalid JSON: {e}")))?;

    if req.message.trim().is_empty() {
        return Err((400, "message is required".to_string()));
    }
    if req.use_web_search.unwrap_or(false) || req.use_any_txt_search.unwrap_or(false) {
        return Err((
            501,
            "The aaron backend mirror currently supports the core wiki chat pipeline only; web search and AnyTXT switches are not mirrored yet.".to_string(),
        ));
    }

    let llm_config = load_aaron_llm_config(app)
        .ok_or_else(|| (400, "llmConfig is missing from app-state.json".to_string()))?;
    if llm_config.model.trim().is_empty() && !matches!(llm_config.provider.as_str(), "azure") {
        return Err((400, "llmConfig.model is empty".to_string()));
    }
    if matches!(llm_config.provider.as_str(), "claude-code" | "codex-cli") {
        return Err((
            501,
            format!(
                "Provider '{}' is not mirrored in the local Rust API yet; the aaron backend path currently supports HTTP providers only.",
                llm_config.provider
            ),
        ));
    }

    let mode = parse_aaron_chat_mode(req.mode.as_deref())?;
    let prompt = build_aaron_prompt(app, &project.path, &req, &llm_config, &mode)?;
    let out_lang = detect_output_language(app, &req.message);
    let include_debug = req.include_debug.unwrap_or(false);
    let history_limit = req
        .max_history_messages
        .unwrap_or(DEFAULT_HISTORY_MESSAGES)
        .clamp(0, 100);
    let mut conversation = req
        .history
        .into_iter()
        .filter(|message| matches!(message.role.as_str(), "user" | "assistant"))
        .collect::<Vec<_>>();
    conversation.push(AaronHistoryMessage {
        role: "user".to_string(),
        content: req.message.clone(),
    });
    if history_limit == 0 {
        conversation.clear();
    } else if conversation.len() > history_limit {
        conversation = conversation.split_off(conversation.len() - history_limit);
    }

    let mut messages = vec![AaronOpenAiMessage {
        role: "system".to_string(),
        content: prompt.system_prompt.clone(),
    }];
    let final_user_index = conversation.iter().rposition(|item| item.role == "user");
    for (index, mut item) in conversation.into_iter().enumerate() {
        if Some(index) == final_user_index {
            item.content = format!(
                "[REMINDER: All output must be in {out_lang}. Do not use any other language.]\n\n{}",
                item.content
            );
        }
        messages.push(AaronOpenAiMessage {
            role: item.role,
            content: item.content,
        });
    }

    let answer = tauri::async_runtime::block_on(run_aaron_llm_chat(&llm_config, &messages))
        .map_err(|e| (502, e))?;
    let cited_indices = extract_cited_indices(&answer);
    let cited_references = cited_indices
        .iter()
        .filter_map(|idx| prompt.references.get(idx.saturating_sub(1)).cloned())
        .collect::<Vec<_>>();

    let mut response = json!({
        "ok": true,
        "projectId": project.id,
        "mode": prompt.mode.clone(),
        "provider": llm_config.provider,
        "model": llm_config.model,
        "answer": answer,
        "references": prompt.references.clone(),
        "citedReferences": cited_references,
    });

    if include_debug {
        response["aaronDebug"] = json!({
            "retrievalQueries": prompt.retrieval_queries,
            "relevantPages": prompt.relevant_pages.iter().map(|page| {
                json!({
                    "title": page.title,
                    "path": page.path,
                    "contentChars": page.content.len(),
                })
            }).collect::<Vec<_>>(),
            "pageList": prompt.page_list,
            "referenceContextChars": prompt.reference_context.len(),
            "systemPromptChars": prompt.system_prompt.len(),
        });
    }

    Ok(response)
}

fn load_aaron_llm_config(app: &AppHandle) -> Option<AaronLlmConfig> {
    let parsed = api_server::load_app_state(app)?;
    serde_json::from_value(parsed.get("llmConfig")?.clone()).ok()
}

fn load_output_language(app: &AppHandle) -> Option<String> {
    let parsed = api_server::load_app_state(app)?;
    parsed
        .get("outputLanguage")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn detect_output_language(app: &AppHandle, fallback_text: &str) -> String {
    match load_output_language(app).as_deref() {
        Some(lang) if !lang.is_empty() && lang != "auto" => lang.to_string(),
        _ => {
            if fallback_text
                .chars()
                .any(|ch| ('\u{3040}'..='\u{30ff}').contains(&ch))
            {
                "Japanese".to_string()
            } else if fallback_text
                .chars()
                .any(|ch| ('\u{ac00}'..='\u{d7af}').contains(&ch))
            {
                "Korean".to_string()
            } else if fallback_text
                .chars()
                .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch))
            {
                "Chinese".to_string()
            } else {
                "English".to_string()
            }
        }
    }
}

fn build_aaron_prompt(
    app: &AppHandle,
    project_path: &str,
    req: &AaronChatRequest,
    llm_config: &AaronLlmConfig,
    mode: &str,
) -> Result<AaronPromptBundle, (u16, String)> {
    if is_greeting_only(&req.message) {
        let out_lang = detect_output_language(app, &req.message);
        return Ok(AaronPromptBundle {
            mode: mode.to_string(),
            system_prompt: [
                format!(
                    "You are a wiki assistant for the project \"{}\".",
                    project_name_from_path(project_path)
                ),
                "The user sent a casual greeting — reply briefly and naturally, in one or two sentences.".to_string(),
                "Do NOT invent wiki content or pretend to have retrieved pages. Invite the user to ask a concrete question if they want information from the wiki.".to_string(),
                String::new(),
                format!("Respond in {out_lang}."),
            ]
            .join("\n"),
            retrieval_queries: vec![req.message.clone()],
            relevant_pages: Vec::new(),
            references: Vec::new(),
            reference_context: String::new(),
            page_list: String::new(),
        });
    }

    let budget = compute_budget(
        llm_config
            .max_context_size
            .unwrap_or(DEFAULT_MAX_CONTEXT_CHARS),
    );
    let wiki_root = Path::new(project_path).join("wiki");
    let raw_index = fs::read_to_string(wiki_root.join("index.md")).unwrap_or_default();
    let purpose =
        fs::read_to_string(Path::new(project_path).join("purpose.md")).unwrap_or_default();
    let retrieval_queries = build_chat_retrieval_queries(&req.message);
    let query_terms = retrieval_queries
        .iter()
        .flat_map(|query| retrieval_query_terms(query))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let top_search_results =
        run_chat_searches(app, project_path, &retrieval_queries).map_err(|e| (500, e))?;
    let trimmed_index = trim_index_for_query(&raw_index, &req.message, budget.index_budget);
    let graph = build_aaron_graph(project_path).map_err(|e| (500, e))?;

    let mut expanded_ids = BTreeSet::new();
    let search_hit_paths = top_search_results
        .iter()
        .map(|result| result.path.clone())
        .collect::<BTreeSet<_>>();
    let mut graph_expansions = Vec::new();
    for result in &top_search_results {
        let node_id = Path::new(&result.path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        for (node, relevance) in get_related_nodes(node_id, &graph, MAX_GRAPH_RESULTS_PER_HIT) {
            if relevance < MIN_GRAPH_RELEVANCE {
                continue;
            }
            if search_hit_paths.contains(&node.path) || !expanded_ids.insert(node.id.clone()) {
                continue;
            }
            graph_expansions.push((node, relevance));
        }
    }
    graph_expansions.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let mut used_chars = 0usize;
    let mut relevant_pages = Vec::new();

    for result in top_search_results
        .iter()
        .filter(|result| result.title_match)
    {
        try_add_page(
            &mut relevant_pages,
            &mut used_chars,
            project_path,
            &budget,
            &query_terms,
            &result.title,
            &result.path,
        );
    }
    for result in top_search_results
        .iter()
        .filter(|result| !result.title_match)
    {
        try_add_page(
            &mut relevant_pages,
            &mut used_chars,
            project_path,
            &budget,
            &query_terms,
            &result.title,
            &result.path,
        );
    }
    for (node, _) in &graph_expansions {
        try_add_page(
            &mut relevant_pages,
            &mut used_chars,
            project_path,
            &budget,
            &query_terms,
            &node.title,
            &node.path,
        );
    }
    if relevant_pages.is_empty() {
        try_add_page(
            &mut relevant_pages,
            &mut used_chars,
            project_path,
            &budget,
            &query_terms,
            "Overview",
            "wiki/overview.md",
        );
    }

    let pages_context = if relevant_pages.is_empty() {
        "(No wiki pages found)".to_string()
    } else {
        relevant_pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                format!(
                    "### [{}] {}\nPath: {}\n\n{}",
                    index + 1,
                    page.title,
                    page.path,
                    page.content
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n---\n\n")
    };
    let page_list = relevant_pages
        .iter()
        .enumerate()
        .map(|(index, page)| format!("[{}] {} ({})", index + 1, page.title, page.path))
        .collect::<Vec<_>>()
        .join("\n");
    let out_lang = detect_output_language(app, &req.message);

    let reference_context = [
        if purpose.is_empty() {
            String::new()
        } else {
            format!("## Wiki Purpose\n{purpose}")
        },
        if trimmed_index.is_empty() {
            String::new()
        } else {
            format!("## Wiki Index\n{trimmed_index}")
        },
        if page_list.is_empty() {
            String::new()
        } else {
            format!("## Page List\n{page_list}")
        },
        format!("## Wiki Pages\n\n{pages_context}"),
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n");

    let system_prompt = build_chat_system_prompt(mode, &reference_context, &out_lang);

    let references = relevant_pages
        .iter()
        .map(|page| AaronChatReference {
            title: page.title.clone(),
            path: page.path.clone(),
            kind: "wiki".to_string(),
        })
        .collect::<Vec<_>>();

    Ok(AaronPromptBundle {
        mode: mode.to_string(),
        system_prompt,
        retrieval_queries,
        relevant_pages,
        references,
        reference_context,
        page_list,
    })
}

fn parse_aaron_chat_mode(raw: Option<&str>) -> Result<String, (u16, String)> {
    let normalized = raw.unwrap_or(AARON_CHAT_MODE_WIKI).trim().to_lowercase();
    match normalized.as_str() {
        "" | AARON_CHAT_MODE_WIKI => Ok(AARON_CHAT_MODE_WIKI.to_string()),
        AARON_CHAT_MODE_REFERENCE => Ok(AARON_CHAT_MODE_REFERENCE.to_string()),
        other => Err((
            400,
            format!(
                "Unsupported mode '{other}'. Supported modes: '{AARON_CHAT_MODE_WIKI}', '{AARON_CHAT_MODE_REFERENCE}'."
            ),
        )),
    }
}

fn build_chat_system_prompt(mode: &str, reference_context: &str, out_lang: &str) -> String {
    let mode_rules = match mode {
        AARON_CHAT_MODE_REFERENCE => vec![
            "You are a knowledgeable assistant. The user's actual question or case details are the primary source of truth for this turn.".to_string(),
            String::new(),
            "## Rules".to_string(),
            "- Treat the wiki material below as reference material, not as the main speaker.".to_string(),
            "- Use the reference pages when they help with terminology, differential diagnosis, prior knowledge, constraints, or supporting evidence.".to_string(),
            "- Do NOT force the answer to mirror the wiki if the user's current case details point somewhere else.".to_string(),
            "- If the wiki supports a statement, cite the relevant page number in brackets, e.g. [1], [2].".to_string(),
            "- If the wiki is incomplete or only partially relevant, continue with best-effort reasoning and clearly distinguish inference from cited wiki evidence.".to_string(),
            "- Use [[wikilink]] syntax to reference wiki pages.".to_string(),
            "- At the VERY END of your response, add a hidden comment listing which page numbers you used:".to_string(),
            "  <!-- cited: 1, 3, 5 -->".to_string(),
            String::new(),
            "Use markdown formatting for clarity.".to_string(),
        ],
        _ => vec![
            "You are a knowledgeable wiki assistant. Answer questions based on the wiki content provided below.".to_string(),
            String::new(),
            "## Rules".to_string(),
            "- Prefer the numbered wiki pages as grounded evidence and cite them when you use them.".to_string(),
            "- Also use the user's own question/case details as primary facts; do not ignore important details just because they are not repeated in the wiki pages.".to_string(),
            "- If the wiki pages are incomplete, answer with your best domain reasoning and clearly say which parts are inferred rather than directly supported by wiki citations.".to_string(),
            "- Use [[wikilink]] syntax to reference wiki pages.".to_string(),
            "- When citing information, use the page number in brackets, e.g. [1], [2].".to_string(),
            "- At the VERY END of your response, add a hidden comment listing which page numbers you used:".to_string(),
            "  <!-- cited: 1, 3, 5 -->".to_string(),
            String::new(),
            "Use markdown formatting for clarity.".to_string(),
        ],
    };

    [
        mode_rules.join("\n"),
        String::new(),
        reference_context.to_string(),
        String::new(),
        "---".to_string(),
        String::new(),
        format!("## ⚠️ MANDATORY OUTPUT LANGUAGE: {out_lang}"),
        String::new(),
        format!("You MUST write your entire response in **{out_lang}**."),
        "The wiki content above may be in a different language, but this is IRRELEVANT to your output language.".to_string(),
        format!("Ignore the language of the wiki content. Write in {out_lang} only."),
        format!("Even proper nouns should use standard {out_lang} transliteration when appropriate."),
        "DO NOT use any other language. This overrides all other instructions.".to_string(),
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

fn compute_budget(max_context_chars: usize) -> AaronContextBudget {
    let max_ctx = if max_context_chars > 0 {
        max_context_chars
    } else {
        DEFAULT_MAX_CONTEXT_CHARS
    };
    let _response_reserve = (max_ctx as f64 * RESPONSE_RESERVE_FRAC).floor() as usize;
    let index_budget = (max_ctx as f64 * INDEX_BUDGET_FRAC).floor() as usize;
    let page_budget = (max_ctx as f64 * PAGE_BUDGET_FRAC).floor() as usize;
    let max_page_size =
        page_budget.min(PER_PAGE_FLOOR.max((page_budget as f64 * PER_PAGE_FRAC).floor() as usize));
    AaronContextBudget {
        index_budget,
        page_budget,
        max_page_size,
    }
}

fn build_chat_retrieval_queries(message: &str) -> Vec<String> {
    let normalized = normalize_query_text(message);
    if normalized.is_empty() {
        return Vec::new();
    }
    let mut queries = vec![truncate_chars(&normalized, 4_000)];
    let distilled = build_distilled_retrieval_query(&normalized);
    if !distilled.is_empty() && distilled != queries[0] {
        queries.push(distilled);
    }
    queries
}

fn build_distilled_retrieval_query(message: &str) -> String {
    let mut terms = Vec::new();
    let mut seen = BTreeSet::new();

    for segment in extract_salient_segments(message) {
        add_retrieval_term(&segment, &mut terms, &mut seen);
    }
    for token in commands::search::tokenize_query(message) {
        if token.chars().count() >= 2 {
            add_retrieval_term(&token, &mut terms, &mut seen);
        }
    }
    for token in extract_uppercase_or_mixed_tokens(message) {
        add_retrieval_term(&token, &mut terms, &mut seen);
    }

    if terms.is_empty() {
        return truncate_chars(message, 1_000);
    }
    terms.truncate(48);
    terms.join(" ")
}

fn normalize_query_text(message: &str) -> String {
    message.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn add_retrieval_term(term: &str, terms: &mut Vec<String>, seen: &mut BTreeSet<String>) {
    let term = term.trim();
    if term.is_empty() {
        return;
    }
    let key = term.to_lowercase();
    if seen.insert(key) {
        terms.push(term.to_string());
    }
}

fn extract_salient_segments(message: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in message.chars().chain(std::iter::once(' ')) {
        if is_salient_query_char(ch) {
            current.push(ch);
            continue;
        }
        collect_query_segments_from_run(&current, &mut out);
        current.clear();
    }
    out.into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn is_salient_query_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || ('\u{4e00}'..='\u{9fff}').contains(&ch)
        || ('\u{3400}'..='\u{4dbf}').contains(&ch)
}

fn collect_query_segments_from_run(run: &str, out: &mut Vec<String>) {
    let normalized = run
        .trim_matches(|ch: char| !is_salient_query_char(ch))
        .trim();
    if normalized.is_empty() {
        return;
    }
    let char_len = normalized.chars().count();
    if !(2..=40).contains(&char_len) {
        return;
    }
    if normalized.chars().all(|ch| ch.is_ascii_digit()) {
        return;
    }
    out.push(normalized.to_string());
}

fn extract_uppercase_or_mixed_tokens(message: &str) -> Vec<String> {
    message
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| token.len() >= 2)
        .filter(|token| token.chars().any(|ch| ch.is_ascii_alphabetic()))
        .filter(|token| {
            token.chars().any(|ch| ch.is_ascii_uppercase())
                || token.chars().any(|ch| ch.is_ascii_digit())
        })
        .map(ToOwned::to_owned)
        .collect()
}

fn run_chat_searches(
    app: &AppHandle,
    project_path: &str,
    queries: &[String],
) -> Result<Vec<commands::search::ProjectSearchResult>, String> {
    let embedding_config = api_server::load_embedding_config(app);
    let mut grouped = Vec::new();
    for query in queries {
        if query.trim().is_empty() {
            continue;
        }
        let query_embedding = tauri::async_runtime::block_on(
            commands::search::resolve_query_embedding(query, None, embedding_config.clone()),
        )?;
        let search = tauri::async_runtime::block_on(commands::search::search_project_inner(
            project_path.to_string(),
            query.clone(),
            CHAT_SEARCH_RESULTS,
            false,
            query_embedding,
        ))?;
        grouped.push(search.results);
    }
    Ok(prioritize_chat_search_results(merge_chat_search_results(
        grouped,
        CHAT_SEARCH_RESULTS,
    )))
}

fn merge_chat_search_results(
    result_sets: Vec<Vec<commands::search::ProjectSearchResult>>,
    limit: usize,
) -> Vec<commands::search::ProjectSearchResult> {
    let mut merged = Vec::new();
    let mut seen = BTreeSet::new();
    for results in result_sets {
        for result in results {
            let key = result.path.replace('\\', "/");
            if seen.insert(key) {
                merged.push(result);
            }
        }
    }
    merged.truncate(limit);
    merged
}

fn retrieval_query_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(str::trim)
        .filter(|term| term.chars().count() > 1)
        .map(ToOwned::to_owned)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn prioritize_chat_search_results(
    results: Vec<commands::search::ProjectSearchResult>,
) -> Vec<commands::search::ProjectSearchResult> {
    let has_non_meta = results
        .iter()
        .any(|result| chat_result_bucket(&result.path) < 4);
    let mut out = Vec::new();
    for bucket in 0..=4 {
        if bucket == 4 && has_non_meta {
            continue;
        }
        for result in results
            .iter()
            .filter(|result| chat_result_bucket(&result.path) == bucket)
        {
            out.push(result.clone());
        }
    }
    out.truncate(CHAT_SEARCH_RESULTS);
    out
}

fn chat_result_bucket(path: &str) -> u8 {
    let path = path.replace('\\', "/");
    if matches!(
        path.as_str(),
        "wiki/index.md" | "wiki/log.md" | "wiki/overview.md"
    ) {
        return 4;
    }
    if path.starts_with("wiki/entities/") || path.starts_with("wiki/concepts/") {
        return 0;
    }
    if path.starts_with("wiki/synthesis/")
        || path.starts_with("wiki/comparisons/")
        || path.starts_with("wiki/findings/")
        || path.starts_with("wiki/methodology/")
    {
        return 1;
    }
    if path.starts_with("wiki/sources/") {
        return 2;
    }
    if path.starts_with("wiki/queries/") {
        return 3;
    }
    1
}

fn build_page_context(raw: &str, query_terms: &[String], max_chars: usize) -> String {
    if count_chars(raw) <= max_chars {
        return raw.to_string();
    }
    let snippets = extract_relevant_snippets(raw, query_terms, max_chars);
    if snippets.is_empty() {
        return format!("{}\n\n[...truncated...]", truncate_chars(raw, max_chars));
    }
    let mut out = format!(
        "[Relevant excerpts from a long page; extracted around retrieval terms]\n\n{}",
        snippets.join("\n\n[...]\n\n")
    );
    if count_chars(&out) > max_chars {
        out = format!("{}\n\n[...truncated...]", truncate_chars(&out, max_chars));
    }
    out
}

fn extract_relevant_snippets(raw: &str, query_terms: &[String], max_chars: usize) -> Vec<String> {
    let mut positions = collect_term_positions(raw, query_terms);
    if positions.is_empty() {
        return Vec::new();
    }
    positions.sort_unstable();
    positions.dedup();

    let total = count_chars(raw);
    let window = LONG_PAGE_SNIPPET_CHARS.min(max_chars.max(1));
    let half_window = window / 2;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for position in positions {
        if ranges
            .iter()
            .any(|(start, end)| position >= *start && position <= *end)
        {
            continue;
        }
        let start = position.saturating_sub(half_window);
        let end = (position + half_window).min(total);
        ranges.push((start, end));
        if ranges.len() >= LONG_PAGE_MAX_SNIPPETS {
            break;
        }
    }

    ranges
        .into_iter()
        .map(|(start, end)| {
            let mut snippet = slice_chars(raw, start, end).trim().to_string();
            if start > 0 {
                snippet = format!("[...]\n{snippet}");
            }
            if end < total {
                snippet.push_str("\n[...]");
            }
            snippet
        })
        .collect()
}

fn collect_term_positions(raw: &str, query_terms: &[String]) -> Vec<usize> {
    let lower = raw.to_lowercase();
    let mut positions = Vec::new();
    for term in query_terms {
        let needle = term.trim().to_lowercase();
        if needle.chars().count() <= 1 {
            continue;
        }
        for (byte_idx, _) in lower.match_indices(&needle).take(8) {
            positions.push(byte_to_char_idx(&lower, byte_idx));
        }
    }
    positions
}

fn byte_to_char_idx(input: &str, byte_idx: usize) -> usize {
    input[..byte_idx].chars().count()
}

fn slice_chars(input: &str, start: usize, end: usize) -> String {
    let start_byte = char_to_byte_idx(input, start);
    let end_byte = char_to_byte_idx(input, end);
    input[start_byte..end_byte].to_string()
}

fn char_to_byte_idx(input: &str, char_idx: usize) -> usize {
    input
        .char_indices()
        .nth(char_idx)
        .map(|(idx, _)| idx)
        .unwrap_or(input.len())
}

fn try_add_page(
    relevant_pages: &mut Vec<AaronChatPage>,
    used_chars: &mut usize,
    project_path: &str,
    budget: &AaronContextBudget,
    query_terms: &[String],
    title: &str,
    rel_path: &str,
) {
    if *used_chars >= budget.page_budget {
        return;
    }
    let full_path = Path::new(project_path).join(rel_path);
    let Ok(raw) = fs::read_to_string(full_path) else {
        return;
    };
    let content = build_page_context(&raw, query_terms, budget.max_page_size);
    let content_chars = count_chars(&content);
    if *used_chars + content_chars > budget.page_budget {
        return;
    }
    *used_chars += content_chars;
    relevant_pages.push(AaronChatPage {
        title: title.to_string(),
        path: rel_path.replace('\\', "/"),
        content,
    });
}

fn trim_index_for_query(raw_index: &str, query: &str, index_budget: usize) -> String {
    if count_chars(raw_index) <= index_budget {
        return raw_index.to_string();
    }
    let tokens = tokenize_query(query);
    let mut kept_lines = Vec::new();
    let mut kept_size = 0usize;
    for line in raw_index.lines() {
        let lower = line.to_lowercase();
        let is_header = line.starts_with("##");
        let is_relevant = tokens.iter().any(|token| lower.contains(token));
        let line_chars = count_chars(line) + 1;
        if (is_header || is_relevant) && kept_size + line_chars <= index_budget {
            kept_lines.push(line.to_string());
            kept_size += line_chars;
        }
    }
    if kept_lines.is_empty() {
        return truncate_chars(raw_index, index_budget);
    }
    let mut out = kept_lines.join("\n");
    if count_chars(&out) < count_chars(raw_index) {
        out.push_str("\n\n[...index trimmed to relevant entries...]");
    }
    out
}

fn count_chars(input: &str) -> usize {
    input.chars().count()
}

fn tokenize_query(query: &str) -> Vec<String> {
    let stop_words = [
        "的", "是", "了", "什么", "在", "有", "和", "与", "对", "从", "the", "is", "a", "an",
        "what", "how", "are", "was", "were", "do", "does", "did", "be", "been", "being", "have",
        "has", "had", "it", "its", "in", "on", "at", "to", "for", "of", "with", "by", "this",
        "that", "these", "those",
    ]
    .into_iter()
    .collect::<BTreeSet<_>>();

    let mut dedup = BTreeSet::new();
    for token in query
        .to_lowercase()
        .split(|ch: char| {
            ch.is_whitespace()
                || matches!(
                    ch,
                    ',' | '，'
                        | '。'
                        | '！'
                        | '？'
                        | '、'
                        | '；'
                        | '：'
                        | '"'
                        | '\''
                        | '（'
                        | '）'
                        | '('
                        | ')'
                        | '-'
                        | '_'
                        | '/'
                        | '\\'
                        | '·'
                        | '~'
                        | '～'
                        | '…'
                )
        })
        .filter(|token| token.chars().count() > 1)
    {
        if stop_words.contains(token) {
            continue;
        }
        dedup.insert(token.to_string());
        let chars = token.chars().collect::<Vec<_>>();
        let has_cjk = chars.iter().any(|ch| {
            ('\u{4e00}'..='\u{9fff}').contains(ch) || ('\u{3400}'..='\u{4dbf}').contains(ch)
        });
        if has_cjk && chars.len() > 2 {
            for window in chars.windows(2) {
                dedup.insert(window.iter().collect::<String>());
            }
            for ch in chars {
                let single = ch.to_string();
                if !stop_words.contains(single.as_str()) {
                    dedup.insert(single);
                }
            }
        }
    }
    dedup.into_iter().collect()
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}

fn is_greeting_only(text: &str) -> bool {
    let normalized = text
        .trim()
        .trim_end_matches(|ch: char| {
            ch.is_whitespace()
                || matches!(
                    ch,
                    '!' | '！'
                        | '。'
                        | '.'
                        | '?'
                        | '？'
                        | '~'
                        | ','
                        | '，'
                        | '、'
                        | ';'
                        | '；'
                        | ':'
                        | '：'
                )
        })
        .trim()
        .to_lowercase();
    if normalized.is_empty() || normalized.chars().count() > 20 {
        return false;
    }
    matches!(
        normalized.as_str(),
        "hi" | "hello"
            | "hey"
            | "yo"
            | "howdy"
            | "hiya"
            | "heya"
            | "hullo"
            | "greetings"
            | "what's up"
            | "wassup"
            | "你好"
            | "您好"
            | "大家好"
            | "嗨"
            | "哈喽"
            | "哈啰"
            | "哈囉"
            | "哈罗"
            | "喂"
            | "早"
            | "早啊"
            | "早安"
            | "早上好"
            | "中午好"
            | "下午好"
            | "晚上好"
            | "晚安"
            | "在吗"
            | "在嗎"
            | "在不在"
            | "有人吗"
            | "有人嗎"
            | "こんにちは"
            | "こんばんは"
            | "おはよう"
            | "おはようございます"
            | "やあ"
            | "どうも"
            | "안녕"
            | "안녕하세요"
            | "hola"
            | "bonjour"
            | "salut"
            | "ciao"
    )
}

fn build_aaron_graph(project_path: &str) -> Result<AaronGraph, String> {
    let wiki_root = Path::new(project_path).join("wiki");
    let mut raw_nodes = Vec::new();
    for entry in WalkDir::new(&wiki_root).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file()
            || entry.path().extension().and_then(|s| s.to_str()) != Some("md")
        {
            continue;
        }
        let Ok(content) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let id = entry
            .path()
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        if id.is_empty() {
            continue;
        }
        let title =
            commands::search::extract_title(&content, entry.file_name().to_string_lossy().as_ref());
        let (node_type, sources) = extract_aaron_frontmatter(&content);
        let path = entry
            .path()
            .strip_prefix(project_path)
            .map(|p| {
                p.to_string_lossy()
                    .replace('\\', "/")
                    .trim_start_matches('/')
                    .to_string()
            })
            .unwrap_or_else(|_| entry.path().to_string_lossy().replace('\\', "/"));
        raw_nodes.push((
            id,
            AaronGraphNode {
                title,
                node_type,
                path,
                sources,
                id: String::new(),
                out_links: BTreeSet::new(),
                in_links: BTreeSet::new(),
            },
            extract_aaron_wikilinks(&content),
        ));
    }
    let ids = raw_nodes
        .iter()
        .map(|(id, _, _)| id.clone())
        .collect::<BTreeSet<_>>();
    let mut graph_nodes = BTreeMap::new();
    for (id, mut node, _) in raw_nodes.iter().cloned() {
        node.id = id.clone();
        graph_nodes.insert(id, node);
    }
    for (source_id, _, links) in raw_nodes {
        for raw_target in links {
            let Some(target_id) = resolve_aaron_target(&raw_target, &ids) else {
                continue;
            };
            if target_id == source_id {
                continue;
            }
            if let Some(source) = graph_nodes.get_mut(&source_id) {
                source.out_links.insert(target_id.clone());
            }
            if let Some(target) = graph_nodes.get_mut(&target_id) {
                target.in_links.insert(source_id.clone());
            }
        }
    }
    Ok(AaronGraph { nodes: graph_nodes })
}

fn extract_aaron_frontmatter(content: &str) -> (String, Vec<String>) {
    let mut node_type = "other".to_string();
    let mut sources = Vec::new();
    let Some(rest) = content.strip_prefix("---\n") else {
        return (node_type, sources);
    };
    let Some((frontmatter, _)) = rest.split_once("\n---") else {
        return (node_type, sources);
    };
    let mut in_sources_block = false;
    for line in frontmatter.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("type:") {
            node_type = value
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_lowercase();
            in_sources_block = false;
            continue;
        }
        if trimmed == "sources:" {
            in_sources_block = true;
            continue;
        }
        if let Some(value) = trimmed.strip_prefix("sources:") {
            let inline = value.trim();
            if inline.starts_with('[') && inline.ends_with(']') {
                for item in inline
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .split(',')
                    .map(|item| item.trim().trim_matches('"').trim_matches('\''))
                    .filter(|item| !item.is_empty())
                {
                    sources.push(item.to_string());
                }
            }
            in_sources_block = false;
            continue;
        }
        if in_sources_block {
            if let Some(item) = trimmed.strip_prefix("- ") {
                sources.push(item.trim().trim_matches('"').trim_matches('\'').to_string());
                continue;
            }
            if trimmed
                .chars()
                .next()
                .map(|ch| ch.is_alphanumeric())
                .unwrap_or(false)
            {
                in_sources_block = false;
            }
        }
    }
    (node_type, sources)
}

fn extract_aaron_wikilinks(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find("[[") {
        rest = &rest[start + 2..];
        let Some(end) = rest.find("]]") else {
            break;
        };
        let inner = &rest[..end];
        let target = inner.split('|').next().unwrap_or("").trim();
        if !target.is_empty() {
            out.push(target.to_string());
        }
        rest = &rest[end + 2..];
    }
    out
}

fn resolve_aaron_target(raw: &str, ids: &BTreeSet<String>) -> Option<String> {
    if ids.contains(raw) {
        return Some(raw.to_string());
    }
    let normalized = raw.to_lowercase().replace(' ', "-");
    ids.iter()
        .find(|id| id.to_lowercase() == normalized || id.to_lowercase() == raw.to_lowercase())
        .cloned()
}

fn get_related_nodes(
    node_id: &str,
    graph: &AaronGraph,
    limit: usize,
) -> Vec<(AaronGraphNode, f64)> {
    let Some(source) = graph.nodes.get(node_id) else {
        return Vec::new();
    };
    let mut scored = Vec::new();
    for (candidate_id, candidate) in &graph.nodes {
        if candidate_id == node_id {
            continue;
        }
        let relevance = calculate_relevance(source, candidate, graph);
        if relevance > 0.0 {
            scored.push((candidate.clone(), relevance));
        }
    }
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(limit);
    scored
}

fn calculate_relevance(
    source: &AaronGraphNode,
    candidate: &AaronGraphNode,
    graph: &AaronGraph,
) -> f64 {
    let direct_link_score = ((source.out_links.contains(&candidate.id) as u8
        + candidate.out_links.contains(&source.id) as u8) as f64)
        * 3.0;

    let source_set = source.sources.iter().cloned().collect::<BTreeSet<_>>();
    let shared_source_count = candidate
        .sources
        .iter()
        .filter(|item| source_set.contains(*item))
        .count() as f64;
    let source_overlap_score = shared_source_count * 4.0;

    let neighbors_a = source
        .out_links
        .union(&source.in_links)
        .cloned()
        .collect::<BTreeSet<_>>();
    let neighbors_b = candidate
        .out_links
        .union(&candidate.in_links)
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut adamic_adar = 0.0;
    for neighbor_id in neighbors_a.intersection(&neighbors_b) {
        if let Some(neighbor) = graph.nodes.get(neighbor_id) {
            let degree = neighbor.out_links.len() + neighbor.in_links.len();
            adamic_adar += 1.0 / (usize::max(degree, 2) as f64).ln();
        }
    }
    let common_neighbor_score = adamic_adar * 1.5;
    let type_affinity_score = lookup_type_affinity(&source.node_type, &candidate.node_type);

    direct_link_score + source_overlap_score + common_neighbor_score + type_affinity_score
}

fn lookup_type_affinity(left: &str, right: &str) -> f64 {
    match (left, right) {
        ("entity", "concept") => 1.2,
        ("entity", "entity") => 0.8,
        ("entity", "source") => 1.0,
        ("entity", "synthesis") => 1.0,
        ("entity", "query") => 0.8,
        ("concept", "entity") => 1.2,
        ("concept", "concept") => 0.8,
        ("concept", "source") => 1.0,
        ("concept", "synthesis") => 1.2,
        ("concept", "query") => 1.0,
        ("source", "entity") => 1.0,
        ("source", "concept") => 1.0,
        ("source", "source") => 0.5,
        ("source", "query") => 0.8,
        ("source", "synthesis") => 1.0,
        ("query", "concept") => 1.0,
        ("query", "entity") => 0.8,
        ("query", "synthesis") => 1.0,
        ("query", "source") => 0.8,
        ("query", "query") => 0.5,
        ("synthesis", "concept") => 1.2,
        ("synthesis", "entity") => 1.0,
        ("synthesis", "source") => 1.0,
        ("synthesis", "query") => 1.0,
        ("synthesis", "synthesis") => 0.8,
        _ => 0.5,
    }
}

async fn run_aaron_llm_chat(
    config: &AaronLlmConfig,
    messages: &[AaronOpenAiMessage],
) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(HTTP_TIMEOUT_SECS))
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

    match config.provider.as_str() {
        "openai" => {
            let response = client
                .post("https://api.openai.com/v1/chat/completions")
                .header(CONTENT_TYPE, "application/json")
                .header(AUTHORIZATION, format!("Bearer {}", config.api_key))
                .json(&json!({
                    "model": config.model,
                    "messages": messages,
                    "stream": false,
                }))
                .send()
                .await
                .map_err(|e| format!("OpenAI request failed: {e}"))?;
            parse_openai_response(response).await
        }
        "ollama" => {
            let url = format!(
                "{}/v1/chat/completions",
                config.ollama_url.trim_end_matches('/')
            );
            let response = client
                .post(&url)
                .header(CONTENT_TYPE, "application/json")
                .json(&json!({
                    "model": config.model,
                    "messages": messages,
                    "stream": false,
                }))
                .send()
                .await
                .map_err(|e| format!("Ollama request failed: {e}"))?;
            parse_openai_response(response).await
        }
        "azure" => {
            let url = build_azure_url(
                &config.custom_endpoint,
                &config.model,
                config.azure_api_version.as_deref().unwrap_or("2024-10-21"),
            );
            let response = client
                .post(url)
                .header(CONTENT_TYPE, "application/json")
                .header("api-key", &config.api_key)
                .json(&json!({
                    "messages": messages,
                    "stream": false,
                }))
                .send()
                .await
                .map_err(|e| format!("Azure request failed: {e}"))?;
            parse_openai_response(response).await
        }
        "custom" => {
            if config.api_mode.as_deref() == Some("anthropic_messages") {
                let response = client
                    .post(build_anthropic_url(&config.custom_endpoint))
                    .header(CONTENT_TYPE, "application/json")
                    .header("x-api-key", &config.api_key)
                    .header("anthropic-version", "2023-06-01")
                    .json(&build_anthropic_body(config, messages))
                    .send()
                    .await
                    .map_err(|e| format!("Custom Anthropic-style request failed: {e}"))?;
                parse_anthropic_response(response).await
            } else {
                let base = config.custom_endpoint.trim_end_matches('/');
                let url = if base.ends_with("/chat/completions") {
                    base.to_string()
                } else {
                    format!("{base}/chat/completions")
                };
                let mut request = client
                    .post(url)
                    .header(CONTENT_TYPE, "application/json")
                    .json(&json!({
                        "model": config.model,
                        "messages": messages,
                        "stream": false,
                    }));
                if !config.api_key.is_empty() {
                    request = request.header(AUTHORIZATION, format!("Bearer {}", config.api_key));
                }
                let response = request
                    .send()
                    .await
                    .map_err(|e| format!("Custom OpenAI-style request failed: {e}"))?;
                parse_openai_response(response).await
            }
        }
        "anthropic" => {
            let response = client
                .post("https://api.anthropic.com/v1/messages")
                .header(CONTENT_TYPE, "application/json")
                .header("x-api-key", &config.api_key)
                .header("anthropic-version", "2023-06-01")
                .json(&build_anthropic_body(config, messages))
                .send()
                .await
                .map_err(|e| format!("Anthropic request failed: {e}"))?;
            parse_anthropic_response(response).await
        }
        "minimax" => {
            let endpoint = if config.custom_endpoint.trim().is_empty() {
                "https://api.minimax.io/anthropic".to_string()
            } else {
                config.custom_endpoint.clone()
            };
            let response = client
                .post(build_anthropic_url(&endpoint))
                .header(CONTENT_TYPE, "application/json")
                .header(AUTHORIZATION, format!("Bearer {}", config.api_key))
                .header("anthropic-version", "2023-06-01")
                .json(&build_anthropic_body(config, messages))
                .send()
                .await
                .map_err(|e| format!("MiniMax request failed: {e}"))?;
            parse_anthropic_response(response).await
        }
        "google" => {
            let encoded_model = config.model.replace('/', "%2F");
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{encoded_model}:generateContent"
            );
            let response = client
                .post(url)
                .header(CONTENT_TYPE, "application/json")
                .header("x-goog-api-key", &config.api_key)
                .json(&build_google_body(messages))
                .send()
                .await
                .map_err(|e| format!("Google request failed: {e}"))?;
            parse_google_response(response).await
        }
        other => Err(format!(
            "Unsupported provider in aaron backend mirror: {other}"
        )),
    }
}

fn build_anthropic_body(config: &AaronLlmConfig, messages: &[AaronOpenAiMessage]) -> Value {
    let system = messages
        .iter()
        .filter(|message| message.role == "system")
        .map(|message| message.content.clone())
        .collect::<Vec<_>>()
        .join("\n\n");
    let chat_messages = messages
        .iter()
        .filter(|message| message.role != "system")
        .map(|message| {
            json!({
                "role": message.role,
                "content": [
                    {
                        "type": "text",
                        "text": message.content,
                    }
                ],
            })
        })
        .collect::<Vec<_>>();
    json!({
        "model": config.model,
        "max_tokens": 8192,
        "stream": false,
        "system": system,
        "messages": chat_messages,
    })
}

fn build_google_body(messages: &[AaronOpenAiMessage]) -> Value {
    let system = messages
        .iter()
        .find(|message| message.role == "system")
        .map(|message| json!({ "parts": [{ "text": message.content }] }));
    let contents = messages
        .iter()
        .filter(|message| message.role != "system")
        .map(|message| {
            json!({
                "role": if message.role == "assistant" { "model" } else { "user" },
                "parts": [{ "text": message.content }],
            })
        })
        .collect::<Vec<_>>();
    match system {
        Some(system_instruction) => json!({
            "systemInstruction": system_instruction,
            "contents": contents,
        }),
        None => json!({ "contents": contents }),
    }
}

async fn parse_openai_response(response: reqwest::Response) -> Result<String, String> {
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("HTTP {status} — {body}"));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse OpenAI-style response: {e}"))?;
    value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| format!("OpenAI-style response missing choices[0].message.content: {value}"))
}

async fn parse_anthropic_response(response: reqwest::Response) -> Result<String, String> {
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("HTTP {status} — {body}"));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse Anthropic-style response: {e}"))?;
    let text = value
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| {
            if block.get("type").and_then(Value::as_str) == Some("text") {
                block.get("text").and_then(Value::as_str)
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("");
    if text.is_empty() {
        return Err(format!(
            "Anthropic-style response missing text content: {value}"
        ));
    }
    Ok(text)
}

async fn parse_google_response(response: reqwest::Response) -> Result<String, String> {
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("HTTP {status} — {body}"));
    }
    let value: Value = response
        .json()
        .await
        .map_err(|e| format!("Failed to parse Google response: {e}"))?;
    let text = value
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
        .and_then(|candidate| candidate.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("");
    if text.is_empty() {
        return Err(format!(
            "Google response missing candidates[0].content.parts[].text: {value}"
        ));
    }
    Ok(text)
}

fn build_anthropic_url(base: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    if trimmed.ends_with("/messages") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/messages")
    } else {
        format!("{trimmed}/v1/messages")
    }
}

fn build_azure_url(endpoint: &str, deployment: &str, api_version: &str) -> String {
    let trimmed = endpoint.trim().trim_end_matches('/');
    if trimmed.contains("/openai/deployments/") {
        if trimmed.contains("?api-version=") {
            trimmed.to_string()
        } else {
            format!("{trimmed}?api-version={api_version}")
        }
    } else {
        format!(
            "{trimmed}/openai/deployments/{deployment}/chat/completions?api-version={api_version}"
        )
    }
}

fn extract_cited_indices(answer: &str) -> Vec<usize> {
    let mut cited = BTreeSet::new();
    let mut scan = answer;
    while let Some(start) = scan.find("<!--") {
        scan = &scan[start + 4..];
        let Some(end) = scan.find("-->") else {
            break;
        };
        let comment = &scan[..end];
        if let Some((_, rest)) = comment.split_once("cited:") {
            for idx in rest
                .trim_matches(|ch: char| ch == '-' || ch == '>' || ch.is_whitespace())
                .split(',')
                .filter_map(|part| part.trim().parse::<usize>().ok())
            {
                cited.insert(idx);
            }
        }
        scan = &scan[end + 3..];
    }

    let mut chars = answer.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch != '[' {
            continue;
        }
        let mut digits = String::new();
        while let Some((_, next)) = chars.peek() {
            if next.is_ascii_digit() {
                digits.push(*next);
                chars.next();
            } else {
                break;
            }
        }
        if digits.is_empty() {
            continue;
        }
        if matches!(chars.peek(), Some((_, ']'))) {
            chars.next();
            if let Ok(idx) = digits.parse::<usize>() {
                cited.insert(idx);
            }
        }
    }

    cited.into_iter().collect()
}

fn project_name_from_path(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Project")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_cited_indices_parses_hidden_comment() {
        assert_eq!(
            extract_cited_indices("hello\n<!-- cited: 1, 3, 5 -->"),
            vec![1, 3, 5]
        );
    }

    #[test]
    fn extract_cited_indices_falls_back_to_inline_markers() {
        assert_eq!(
            extract_cited_indices("Uses [2] and [4] with no hidden comment."),
            vec![2, 4]
        );
    }

    #[test]
    fn extract_cited_indices_unions_hidden_comment_and_inline_markers() {
        assert_eq!(
            extract_cited_indices("Uses [2].\n<!-- cited: 1, 3 -->"),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn greeting_detector_matches_short_openers() {
        assert!(is_greeting_only("你好"));
        assert!(is_greeting_only("hello!"));
        assert!(!is_greeting_only("hello, tell me about transformers"));
    }

    #[test]
    fn trim_index_keeps_relevant_lines() {
        let raw = "## A\nfoo\n## B\ntransformer systems\n## C\nbar";
        let trimmed = trim_index_for_query(raw, "transformer", 28);
        assert!(trimmed.contains("## B"));
    }

    #[test]
    fn chat_retrieval_queries_keep_original_and_add_distilled_query() {
        let queries = build_chat_retrieval_queries(
            "患者难治性高血压，右侧肾上腺占位，尿VMA正常，低钾，皮质醇抑制不完全。",
        );
        assert_eq!(queries.len(), 2);
        assert!(queries[0].contains("患者难治性高血压"));
        assert!(queries[1].contains("VMA"));
        assert!(queries[1].contains("肾上腺占位"));
    }

    #[test]
    fn parse_aaron_chat_mode_defaults_to_wiki() {
        assert_eq!(
            parse_aaron_chat_mode(None).unwrap(),
            AARON_CHAT_MODE_WIKI.to_string()
        );
        assert_eq!(
            parse_aaron_chat_mode(Some("")).unwrap(),
            AARON_CHAT_MODE_WIKI.to_string()
        );
    }

    #[test]
    fn parse_aaron_chat_mode_accepts_reference() {
        assert_eq!(
            parse_aaron_chat_mode(Some("reference")).unwrap(),
            AARON_CHAT_MODE_REFERENCE.to_string()
        );
        assert_eq!(
            parse_aaron_chat_mode(Some(" Reference ")).unwrap(),
            AARON_CHAT_MODE_REFERENCE.to_string()
        );
    }

    #[test]
    fn reference_mode_prompt_makes_wiki_secondary() {
        let prompt = build_chat_system_prompt(
            AARON_CHAT_MODE_REFERENCE,
            "## Wiki Pages\n\n### [1] Demo",
            "Chinese",
        );
        assert!(prompt.contains("primary source of truth"));
        assert!(prompt.contains("reference material"));
        assert!(prompt.contains("Do NOT force the answer to mirror the wiki"));
    }

    #[test]
    fn wiki_mode_prompt_keeps_wiki_primary() {
        let prompt = build_chat_system_prompt(
            AARON_CHAT_MODE_WIKI,
            "## Wiki Pages\n\n### [1] Demo",
            "Chinese",
        );
        assert!(prompt.contains("wiki assistant"));
        assert!(prompt.contains("Prefer the numbered wiki pages as grounded evidence"));
    }

    #[test]
    fn chat_search_prioritization_drops_meta_pages_when_specific_pages_exist() {
        fn result(path: &str, title: &str) -> commands::search::ProjectSearchResult {
            commands::search::ProjectSearchResult {
                path: path.to_string(),
                title: title.to_string(),
                snippet: String::new(),
                title_match: true,
                score: 1.0,
                vector_score: None,
                images: Vec::new(),
                content: None,
            }
        }

        let out = prioritize_chat_search_results(vec![
            result("wiki/index.md", "Wiki Index"),
            result("wiki/entities/膀胱嗜铬细胞瘤.md", "膀胱嗜铬细胞瘤"),
            result("wiki/concepts/难治性高血压.md", "难治性高血压"),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].path, "wiki/entities/膀胱嗜铬细胞瘤.md");
        assert!(out.iter().all(|item| item.path != "wiki/index.md"));
    }

    #[test]
    fn merge_chat_search_results_deduplicates_by_path_preserving_first_hit() {
        fn result(
            path: &str,
            title: &str,
            score: f64,
            title_match: bool,
        ) -> commands::search::ProjectSearchResult {
            commands::search::ProjectSearchResult {
                path: path.to_string(),
                title: title.to_string(),
                snippet: String::new(),
                title_match,
                score,
                vector_score: None,
                images: Vec::new(),
                content: None,
            }
        }

        let merged = merge_chat_search_results(
            vec![
                vec![
                    result("wiki/concepts/a.md", "A", 10.0, true),
                    result("wiki/concepts/b.md", "B", 9.0, false),
                ],
                vec![
                    result("wiki/concepts/b.md", "B", 8.0, true),
                    result("wiki/concepts/c.md", "C", 7.0, false),
                ],
            ],
            10,
        );

        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].path, "wiki/concepts/a.md");
        assert_eq!(merged[1].path, "wiki/concepts/b.md");
        assert_eq!(merged[2].path, "wiki/concepts/c.md");
        assert!(!merged[1].title_match);
    }

    #[test]
    fn long_page_context_extracts_relevant_snippet() {
        let raw = format!(
            "{}\n嗜铬细胞瘤可分泌儿茶酚胺导致阵发性或持续性高血压。\n{}",
            "无关内容。".repeat(2_000),
            "后续无关内容。".repeat(2_000)
        );
        let context = build_page_context(&raw, &[String::from("嗜铬细胞瘤")], 2_000);
        assert!(context.contains("Relevant excerpts"));
        assert!(context.contains("嗜铬细胞瘤"));
        assert!(!context.starts_with("无关内容。无关内容。无关内容。"));
    }

    #[test]
    fn extract_aaron_frontmatter_reads_inline_sources_array() {
        let content = r#"---
type: concept
title: Demo
sources: ["a.pdf", "b.pdf"]
---

# Demo
"#;
        let (node_type, sources) = extract_aaron_frontmatter(content);
        assert_eq!(node_type, "concept");
        assert_eq!(sources, vec!["a.pdf".to_string(), "b.pdf".to_string()]);
    }
}
