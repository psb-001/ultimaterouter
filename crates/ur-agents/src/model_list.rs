//! Read and edit only the model entries owned by Ultimate Router.
use jsonc_parser::cst::CstRootNode;
use serde_json::Value;
use std::path::Path;
use ur_core::{UrError, UrResult};

#[derive(Default, Clone, Debug)]
pub struct ModelChanges {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl ModelChanges {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

pub fn has_model_list(id: &str) -> bool {
    matches!(
        id,
        "pi" | "opencode"
            | "openclaw"
            | "crush"
            | "continue"
            | "factory-droid"
            | "github-copilot"
            | "zed"
    )
}

pub fn read_model_list(id: &str, path: &Path) -> Vec<String> {
    if !has_model_list(id) || !path.metadata().is_ok_and(|m| m.len() <= 4 * 1024 * 1024) {
        return vec![];
    }
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| edit_list(id, &raw, &[]).ok())
        .map(|(models, _)| models)
        .unwrap_or_default()
}

pub(crate) fn owned_id<'a>(id: &str, entry: &'a Value) -> Option<&'a str> {
    let key = match id {
        "continue" if entry["title"].as_str()?.starts_with("Ultimate Router (") => "model",
        "factory-droid"
            if entry["model_display_name"]
                .as_str()?
                .starts_with("Ultimate Router (") =>
        {
            "model"
        }
        "github-copilot" if entry["vendor"] == "ultimate-router" => "model",
        "zed"
            if entry["display_name"]
                .as_str()?
                .starts_with("Ultimate Router (") =>
        {
            "name"
        }
        "pi" | "openclaw" | "crush" => "id",
        _ => return None,
    };
    entry[key].as_str()
}

pub(crate) fn edit_list(
    id: &str,
    raw: &str,
    removed: &[String],
) -> UrResult<(Vec<String>, String)> {
    let mut models = Vec::new();
    let mut retain = |name: &str| {
        if !name.contains('/') {
            return true;
        }
        if removed.iter().any(|m| m == name) {
            return false;
        }
        if !models.iter().any(|m| m == name) {
            models.push(name.to_owned());
        }
        true
    };
    if id == "opencode" {
        let doc = CstRootNode::parse(raw, &Default::default())
            .map_err(|e| UrError::config(e.to_string()))?;
        if let Some(root) = doc.object_value()
            && let Some(map) = root
                .object_value("providers")
                .or_else(|| root.object_value("provider"))
            && let Some(router) = map.object_value("ultimate-router")
            && let Some(entries) = router.object_value("models")
        {
            for prop in entries.properties() {
                if let Some(name) = prop.decoded_name()
                    && !retain(&name)
                {
                    prop.remove();
                }
            }
        }
        return Ok((models, doc.to_string()));
    }
    let pointer = match id {
        "pi" | "crush" => "/providers/ultimate-router/models",
        "openclaw" => "/models/providers/ultimate-router/models",
        "continue" | "github-copilot" => "/models",
        "factory-droid" => "/custom_models",
        "zed" => "/language_models/openai/available_models",
        _ => return Err(UrError::config("This agent does not support model lists")),
    };
    let mut doc: Value = serde_json::from_str(raw).map_err(|e| UrError::config(e.to_string()))?;
    if let Some(entries) = doc.pointer_mut(pointer).and_then(Value::as_array_mut) {
        // Pi also needs a plain RPC alias for pinned reasoning efforts. Keep
        // the alias tied to its visible model rather than listing it twice.
        let pinned: Vec<_> = entries
            .iter()
            .filter_map(|entry| {
                let name = entry["id"].as_str()?;
                let (base, suffix) = name.strip_suffix(')')?.rsplit_once('(')?;
                suffix.parse::<ur_core::ThinkingLevel>().ok()?;
                Some((base.to_owned(), name.to_owned()))
            })
            .collect();
        entries.retain(|entry| {
            if id == "pi"
                && entry.pointer("/samplingParams/reasoning_effort").is_some()
                && let Some(base) = entry["id"].as_str()
                && pinned.iter().any(|(b, _)| b == base)
            {
                return pinned
                    .iter()
                    .any(|(b, name)| b == base && !removed.contains(name));
            }
            owned_id(id, entry).is_none_or(&mut retain)
        });
    }
    Ok((
        models,
        if removed.is_empty() {
            String::new()
        } else {
            doc.to_string()
        },
    ))
}
