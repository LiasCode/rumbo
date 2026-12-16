use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rumbo_serve::{
    Failure,
    wire::{Call, Called, Image, Listed, Listing, Tool},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Config, Connection};

#[derive(Default)]
pub struct Tools {
    names: HashMap<String, String>,
    pub listed: Listed,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    tools: Vec<Offered>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offered {
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    input_schema: Option<Value>,
}

impl Tools {
    pub async fn list(
        connection: &Arc<Connection>,
        config: &Config,
    ) -> Result<(Self, Vec<Tool>), Failure> {
        let mut params = json!({});
        let mut seen = HashSet::new();
        let mut offered = Vec::new();

        loop {
            let answer = connection.request("tools/list", params).await?;
            let page: Page = serde_json::from_value(answer)
                .map_err(|_| Failure::new("invalid MCP tool list"))?;
            offered.extend(page.tools);

            let Some(cursor) = page.next_cursor.filter(|s| !s.is_empty()) else {
                break;
            };
            if !seen.insert(cursor.clone()) {
                return Err(Failure::new("the MCP tool list repeats a cursor"));
            }
            params = json!({"cursor":cursor});
        }

        let wanted: Vec<_> = config
            .tools
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        for name in &wanted {
            if !offered.iter().any(|tool| tool.name == *name) {
                let mut known: Vec<_> = offered.iter().map(|tool| tool.name.as_str()).collect();
                known.sort_unstable();
                return Err(Failure::new(format!(
                    "tools names {name:?}, which the server does not have; it has {}",
                    known.join(", ")
                )));
            }
        }

        let mut tools = Self::default();
        let mut declared = Vec::new();
        for tool in offered {
            let chosen = wanted.contains(&tool.name.as_str());
            let description = if tool.description.is_empty() {
                tool.title
            } else {
                tool.description
            };
            tools.listed.values.push(Listing {
                value: tool.name.clone(),
                label: if chosen { "chosen" } else { "" }.to_string(),
                description: description
                    .trim()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string(),
            });

            if chosen || wanted.is_empty() {
                let name = format!("{}{}", config.prefix, tool.name);
                tools.names.insert(name.clone(), tool.name);
                declared.push(Tool {
                    name,
                    description,
                    schema: tool
                        .input_schema
                        .unwrap_or_else(|| json!({"type":"object"})),
                });
            }
        }
        Ok((tools, declared))
    }

    pub fn arguments(&self, call: Call) -> Result<Value, Failure> {
        let name = self
            .names
            .get(&call.name)
            .ok_or_else(|| Failure::new(format!("there is no tool {:?}", call.name)))?;
        let arguments = match call.args {
            Some(args) => {
                serde_json::from_str(args.get()).map_err(|_| Failure::new("invalid arguments"))?
            }
            None => json!({}),
        };
        Ok(json!({"name":name,"arguments":arguments}))
    }
}

pub fn result(answer: Value) -> Result<Called, Failure> {
    let mut result = Called {
        is_error: answer["isError"] == true,
        ..Called::default()
    };
    let mut lines = Vec::new();
    let invalid = || Failure::new("invalid MCP tool result");

    if let Some(content) = answer.get("content") {
        for part in content.as_array().ok_or_else(invalid)? {
            match part["type"].as_str().ok_or_else(invalid)? {
                "text" => lines.push(part["text"].as_str().ok_or_else(invalid)?.to_string()),
                "image" => result.images.push(Image {
                    media_type: part["mimeType"].as_str().ok_or_else(invalid)?.to_string(),
                    data: part["data"].as_str().ok_or_else(invalid)?.to_string(),
                }),
                "resource" => {
                    let resource = &part["resource"];
                    match resource["text"].as_str().filter(|s| !s.is_empty()) {
                        Some(text) => lines.push(text.to_string()),
                        None => lines.push(format!(
                            "[resource {}, which is not text]",
                            resource["uri"].as_str().unwrap_or_default()
                        )),
                    }
                }
                "resource_link" => lines.push(format!(
                    "[resource {}]",
                    part["uri"].as_str().unwrap_or_default()
                )),
                kind => lines.push(format!("[{kind} content, which cannot be shown]")),
            }
        }
    }
    if lines.is_empty()
        && let Some(data) = answer.get("structuredContent")
    {
        lines.push(data.to_string());
    }
    result.text = lines.join("\n");
    Ok(result)
}
