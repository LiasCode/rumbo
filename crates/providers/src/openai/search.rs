//! The web search of the Responses API, which the model does on its own
//! where it runs.

use rumbo_serve::wire::{Choice, Kind as Type};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::web::{self, Domains, Location, Reach};

/// The type of the item a search leaves in an answer.
pub const SEARCH_CALL: &str = "web_search_call";

/// The options of the search. The server decides on each that is empty.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Search {
    pub web_search: bool,
    pub web_search_live: bool,
    pub web_search_context: String,
    pub web_search_budget: String,
    #[serde(flatten)]
    pub reach: Reach,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            web_search: false,
            web_search_live: true,
            web_search_context: String::new(),
            web_search_budget: String::new(),
            reach: Reach::default(),
        }
    }
}

#[derive(Serialize)]
pub struct SearchTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    external_web_access: Option<bool>,
    #[serde(skip_serializing_if = "str::is_empty")]
    search_context_size: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    return_token_budget: &'a str,
    /// It goes also when it says nothing: without it, OpenAI takes the
    /// person to be in the United States.
    user_location: Location<'a>,
    #[serde(skip_serializing_if = "Domains::is_empty")]
    filters: Domains<'a>,
}

impl Search {
    /// The tool that lets the model search, when it was chosen.
    pub fn tool(&self) -> Option<SearchTool<'_>> {
        self.web_search.then(|| SearchTool {
            kind: "web_search",
            external_web_access: (!self.web_search_live).then_some(false),
            search_context_size: &self.web_search_context,
            return_token_budget: &self.web_search_budget,
            user_location: self.reach.location(),
            filters: self.reach.domains(),
        })
    }
}

pub fn choices() -> Vec<Choice> {
    let own = vec![
        Choice {
            name: "web_search",
            kind: Type::Boolean,
            default: Some(json!(false)),
            description: "Whether the model can search the web, with the Responses API. OpenAI \
                          runs the searches, which an API key pays for apart.",
            ..Choice::default()
        },
        Choice {
            name: "web_search_live",
            kind: Type::Boolean,
            default: Some(json!(true)),
            description: "Whether a search reads the web as it is now, or only what OpenAI \
                          has stored of it",
            ..Choice::default()
        },
        Choice {
            name: "web_search_context",
            accepted: &["low", "medium", "high"],
            default: Some(json!("")),
            description: "How much of what a search finds the model reads. Empty, medium.",
            ..Choice::default()
        },
        Choice {
            name: "web_search_budget",
            accepted: &["default", "unlimited"],
            default: Some(json!("")),
            description: "How much the searches of an answer can bring in all: unlimited is \
                          for long research, and slower. Empty, default.",
            ..Choice::default()
        },
    ];

    own.into_iter().chain(web::choices()).collect()
}

/// What the model did on the web, by the item it left, for a person to
/// read.
pub fn told(item: &Value) -> Option<String> {
    let action = item.get("action")?;
    let text = |name: &str| action.get(name).and_then(Value::as_str);

    match text("type")? {
        "search" => {
            let queries: Vec<&str> = action
                .get("queries")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();

            (!queries.is_empty()).then(|| web::searched(&queries.join("; ")))
        }

        "open_page" | "find_in_page" => text("url").map(web::opened),

        _ => None,
    }
}
