use serde_json::{json, Map, Value};
use tauri::AppHandle;

use crate::api_server;
use crate::api_server::ProjectEntry;
use crate::clip_server;
use crate::commands::project;

pub fn handle_get_settings(app: &AppHandle) -> Result<Value, (u16, String)> {
    let state = api_server::load_app_state(app).unwrap_or_else(|| json!({}));
    Ok(json!({
        "ok": true,
        "settings": {
            "llmConfig": state.get("llmConfig").cloned().unwrap_or_else(|| json!({})),
            "providerConfigs": state.get("providerConfigs").cloned().unwrap_or_else(|| json!({})),
            "activePresetId": state.get("activePresetId").cloned().unwrap_or(Value::Null),
            "apiConfig": state.get("apiConfig").cloned().unwrap_or_else(|| json!({})),
        }
    }))
}

pub fn handle_post_settings(app: &AppHandle, body: &str) -> Result<Value, (u16, String)> {
    let payload: Value =
        serde_json::from_str(body).map_err(|e| (400, format!("Invalid JSON: {e}")))?;
    let patch = payload
        .as_object()
        .ok_or_else(|| (400, "Settings payload must be a JSON object".to_string()))?;

    let mut state = api_server::load_app_state(app).unwrap_or_else(|| json!({}));
    let state_obj = ensure_object_mut(&mut state)?;

    if let Some(llm_patch) = patch.get("llmConfig") {
        merge_named_object(state_obj, "llmConfig", llm_patch)?;
        validate_llm_config(state_obj.get("llmConfig"))?;
    }
    if let Some(provider_configs_patch) = patch.get("providerConfigs") {
        merge_named_object(state_obj, "providerConfigs", provider_configs_patch)?;
    }
    if let Some(active_preset_id) = patch.get("activePresetId") {
        if !(active_preset_id.is_null() || active_preset_id.is_string()) {
            return Err((400, "activePresetId must be a string or null".to_string()));
        }
        state_obj.insert("activePresetId".to_string(), active_preset_id.clone());
    }
    if let Some(api_patch) = patch.get("apiConfig") {
        merge_named_object(state_obj, "apiConfig", api_patch)?;
        validate_api_config(state_obj.get("apiConfig"))?;
    }

    let llm_config = state_obj
        .get("llmConfig")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let provider_configs = state_obj
        .get("providerConfigs")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let active_preset_id = state_obj
        .get("activePresetId")
        .cloned()
        .unwrap_or(Value::Null);
    let api_config = state_obj
        .get("apiConfig")
        .cloned()
        .unwrap_or_else(|| json!({}));

    api_server::save_app_state(app, &state)
        .map_err(|e| (500, format!("Failed to save app-state.json: {e}")))?;

    Ok(json!({
        "ok": true,
        "settings": {
            "llmConfig": llm_config,
            "providerConfigs": provider_configs,
            "activePresetId": active_preset_id,
            "apiConfig": api_config,
        }
    }))
}

pub fn handle_select_current_project(app: &AppHandle, body: &str) -> Result<Value, (u16, String)> {
    let payload: Value =
        serde_json::from_str(body).map_err(|e| (400, format!("Invalid JSON: {e}")))?;
    let request = payload
        .as_object()
        .ok_or_else(|| (400, "Project selection payload must be a JSON object".to_string()))?;

    let selector = request
        .get("projectId")
        .or_else(|| request.get("id"))
        .or_else(|| request.get("path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            (
                400,
                "projectId, id, or path is required to select the current project".to_string(),
            )
        })?;

    let project = api_server::resolve_project(app, selector).map_err(|e| (404, e))?;

    persist_selected_project(app, &project)?;

    let current_project = api_server::resolve_project(app, "current").map_err(|e| (500, e))?;
    Ok(json!({
        "ok": true,
        "currentProject": current_project,
    }))
}

pub fn handle_create_or_register_project(
    app: &AppHandle,
    body: &str,
) -> Result<Value, (u16, String)> {
    let payload: Value =
        serde_json::from_str(body).map_err(|e| (400, format!("Invalid JSON: {e}")))?;
    let request = payload
        .as_object()
        .ok_or_else(|| (400, "Project payload must be a JSON object".to_string()))?;

    let mode = request
        .get("mode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("register");

    let selected = match mode {
        "create" => {
            let name = request
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| (400, "name is required when mode=create".to_string()))?;
            let parent_dir = request
                .get("parentDir")
                .or_else(|| request.get("path"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| (400, "parentDir is required when mode=create".to_string()))?;
            let created = project::create_project(name.to_string(), parent_dir.to_string())
                .map_err(|e| (400, e))?;
            api_server::resolve_project(app, &created.path).unwrap_or(ProjectEntry {
                id: created.path.clone(),
                name: created.name,
                path: created.path,
                current: false,
            })
        }
        "register" | "open" => {
            let path = request
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| (400, "path is required when mode=register".to_string()))?;
            let opened = project::open_project(path.to_string()).map_err(|e| (400, e))?;
            api_server::resolve_project(app, &opened.path).unwrap_or(ProjectEntry {
                id: opened.path.clone(),
                name: opened.name,
                path: opened.path,
                current: false,
            })
        }
        other => {
            return Err((
                400,
                format!("Unsupported mode: {other}. Use create or register"),
            ))
        }
    };

    persist_selected_project(app, &selected)?;

    let current_project = api_server::resolve_project(app, "current").map_err(|e| (500, e))?;
    let projects = api_server::load_projects(app);
    Ok(json!({
        "ok": true,
        "currentProject": current_project,
        "projects": projects,
    }))
}

fn ensure_object_mut(value: &mut Value) -> Result<&mut Map<String, Value>, (u16, String)> {
    if !value.is_object() {
        *value = Value::Object(Map::new());
    }
    value
        .as_object_mut()
        .ok_or_else(|| (500, "App state root must be a JSON object".to_string()))
}

fn merge_named_object(
    root: &mut Map<String, Value>,
    key: &str,
    patch: &Value,
) -> Result<(), (u16, String)> {
    let patch_obj = patch
        .as_object()
        .ok_or_else(|| (400, format!("{key} must be a JSON object")))?;

    let entry = root
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    let target = entry
        .as_object_mut()
        .ok_or_else(|| (500, format!("{key} could not be converted into an object")))?;
    deep_merge_objects(target, patch_obj);
    Ok(())
}

fn deep_merge_objects(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (key, patch_value) in patch {
        match (target.get_mut(key), patch_value) {
            (Some(Value::Object(target_obj)), Value::Object(patch_obj)) => {
                deep_merge_objects(target_obj, patch_obj);
            }
            _ => {
                target.insert(key.clone(), patch_value.clone());
            }
        }
    }
}

fn validate_llm_config(value: Option<&Value>) -> Result<(), (u16, String)> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Ok(());
    };
    if let Some(provider) = obj.get("provider") {
        if !provider.is_string() {
            return Err((400, "llmConfig.provider must be a string".to_string()));
        }
    }
    if let Some(model) = obj.get("model") {
        if !model.is_string() {
            return Err((400, "llmConfig.model must be a string".to_string()));
        }
    }
    if let Some(max_ctx) = obj.get("maxContextSize") {
        let Some(max_ctx) = max_ctx.as_u64() else {
            return Err((400, "llmConfig.maxContextSize must be a positive integer".to_string()));
        };
        if max_ctx == 0 {
            return Err((400, "llmConfig.maxContextSize must be greater than 0".to_string()));
        }
    }
    Ok(())
}

fn validate_api_config(value: Option<&Value>) -> Result<(), (u16, String)> {
    let Some(obj) = value.and_then(Value::as_object) else {
        return Ok(());
    };
    for key in ["enabled", "allowUnauthenticated", "mcpEnabled"] {
        if let Some(v) = obj.get(key) {
            if !v.is_boolean() {
                return Err((400, format!("apiConfig.{key} must be a boolean")));
            }
        }
    }
    if let Some(token) = obj.get("token") {
        if !token.is_string() {
            return Err((400, "apiConfig.token must be a string".to_string()));
        }
    }
    Ok(())
}

fn upsert_recent_project(root: &mut Map<String, Value>, project: &ProjectEntry) {
    let next = json!({
        "id": project.id,
        "name": project.name,
        "path": project.path,
    });
    let mut items = root
        .get("recentProjects")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| {
            entry
                .get("path")
                .and_then(Value::as_str)
                .map(|path| path != project.path)
                .unwrap_or(true)
        })
        .collect::<Vec<_>>();
    items.insert(0, next);
    items.truncate(10);
    root.insert("recentProjects".to_string(), Value::Array(items));
}

fn persist_selected_project(app: &AppHandle, project: &ProjectEntry) -> Result<(), (u16, String)> {
    clip_server::set_current_project_path(project.path.clone()).map_err(|e| (500, e))?;
    clip_server::remember_project(project.name.clone(), project.path.clone())
        .map_err(|e| (500, e))?;

    let mut state = api_server::load_app_state(app).unwrap_or_else(|| json!({}));
    let state_obj = ensure_object_mut(&mut state)?;
    state_obj.insert(
        "lastProject".to_string(),
        json!({
            "id": project.id,
            "name": project.name,
            "path": project.path,
        }),
    );
    upsert_recent_project(state_obj, project);

    api_server::save_app_state(app, &state)
        .map_err(|e| (500, format!("Failed to save app-state.json: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_merge_objects_merges_nested_keys() {
        let mut target = json!({
            "llmConfig": {
                "provider": "custom",
                "reasoning": { "mode": "auto", "foo": true }
            }
        });
        let patch = json!({
            "llmConfig": {
                "model": "deepseek-v4-flash",
                "reasoning": { "mode": "high" }
            }
        });
        let root = target.as_object_mut().unwrap();
        merge_named_object(root, "llmConfig", &patch["llmConfig"]).unwrap();
        assert_eq!(target["llmConfig"]["provider"], "custom");
        assert_eq!(target["llmConfig"]["model"], "deepseek-v4-flash");
        assert_eq!(target["llmConfig"]["reasoning"]["mode"], "high");
        assert_eq!(target["llmConfig"]["reasoning"]["foo"], true);
    }

    #[test]
    fn validate_api_config_rejects_non_boolean_flags() {
        let value = json!({ "enabled": "yes" });
        assert!(validate_api_config(Some(&value)).is_err());
    }

    #[test]
    fn upsert_recent_project_moves_selected_project_to_front() {
        let mut root = json!({
            "recentProjects": [
                { "id": "b", "name": "B", "path": "/b" },
                { "id": "a", "name": "A", "path": "/a" }
            ]
        })
        .as_object()
        .unwrap()
        .clone();
        let project = ProjectEntry {
            id: "a".to_string(),
            name: "A".to_string(),
            path: "/a".to_string(),
            current: true,
        };
        upsert_recent_project(&mut root, &project);
        let recent = root["recentProjects"].as_array().unwrap();
        assert_eq!(recent[0]["path"], "/a");
        assert_eq!(recent[1]["path"], "/b");
    }
}
