//! What can be chosen for the requests of the Messages API. What a request
//! says besides, such as when to stop or which tool to call, is the
//! harness's to decide.

use rumbo_serve::wire::{Choice, Kind as Type};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::web::{self, Reach};

pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// The thinking that is as much as the model sees fit, which is what most do
/// when nothing is chosen.
pub const ADAPTIVE: &str = "adaptive";

/// The thinking that takes a budget.
pub const ENABLED: &str = "enabled";

pub const THINKINGS: &[&str] = &[ADAPTIVE, "between_tools", "disabled", ENABLED];

/// The ways to show the thinking that are in preview.
pub const UPDATES: &str = "updates";
pub const TITLES: &str = "titles";

/// How many tokens of a page the model reads unless a person says otherwise.
/// Without a limit one page can fill most of the context, and every request
/// after it pays for that again.
const PAGE: u32 = 25_000;

/// The options of a request. The API decides on each that is empty.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub effort: String,
    pub thinking: String,
    /// The tokens to think with, when the thinking takes a budget.
    pub thinking_budget: u32,
    pub thinking_display: String,
    pub speed: String,
    /// The models that answer in place of one that declines.
    pub fallback: String,
    pub task_budget: u32,
    pub cache_ttl: String,
    pub service_tier: String,
    pub parallel_tools: bool,
    pub web_search: bool,
    pub web_fetch: bool,
    /// How many times an answer can use each of those. 0 is no limit.
    pub web_max_uses: u32,
    /// How many tokens of a page the model reads. 0 is no limit.
    pub web_fetch_tokens: u32,
    #[serde(flatten)]
    pub reach: Reach,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            effort: String::new(),
            thinking: String::new(),
            thinking_budget: 0,
            thinking_display: String::new(),
            speed: String::new(),
            fallback: String::new(),
            task_budget: 0,
            cache_ttl: String::new(),
            service_tier: String::new(),
            parallel_tools: true,
            web_search: false,
            web_fetch: false,
            web_max_uses: 0,
            web_fetch_tokens: PAGE,
            reach: Reach::default(),
        }
    }
}

pub fn choices() -> Vec<Choice> {
    let own = vec![
        Choice {
            name: "effort",
            accepted: EFFORTS,
            default: Some(json!("")),
            description: "How much the model thinks and how thorough it is. Empty, the model's \
                          own default applies.",
            ..Choice::default()
        },
        Choice {
            name: "thinking",
            accepted: THINKINGS,
            default: Some(json!("")),
            description: "Whether the model thinks before it answers: adaptive, as much as it \
                          sees fit; between_tools, only to tell its progress; disabled; or \
                          enabled, with thinking_budget, for the models from before adaptive. \
                          The list of models says which each takes. Empty, the model's own \
                          default applies.",
            ..Choice::default()
        },
        Choice {
            name: "thinking_budget",
            kind: Type::Number,
            default: Some(json!(0)),
            description: "How many tokens the model can think with when thinking is enabled: \
                          1024 or more, and fewer than an answer can have",
            ..Choice::default()
        },
        Choice {
            name: "thinking_display",
            accepted: &["summarized", UPDATES, TITLES, "omitted"],
            default: Some(json!("")),
            description: "Shows what the model thinks while it works: summarized; updates, \
                          its notes on the way from one tool to the next; titles, a line for \
                          each thing it goes through; or omitted, nothing. Empty, the model's \
                          own default applies: the newest show nothing.",
            ..Choice::default()
        },
        Choice {
            name: "speed",
            accepted: &["standard", "fast"],
            default: Some(json!("")),
            description: "fast writes the answer up to 2.5 times faster at a higher price, on \
                          the models that have it. Empty, standard.",
            ..Choice::default()
        },
        Choice {
            name: "fallback",
            default: Some(json!("")),
            description: "Who answers when the model declines for safety: default, the models \
                          Anthropic picks, or up to three of your own, separated by commas. \
                          Empty, nobody does.",
            ..Choice::default()
        },
        Choice {
            name: "task_budget",
            kind: Type::Number,
            default: Some(json!(0)),
            description: "How many tokens the model plans each task for, 20000 or more, with \
                          its tool calls and their results. It is told how many are left, and \
                          wraps up as they run out. 0, it is told of none.",
            ..Choice::default()
        },
        Choice {
            name: "cache_ttl",
            accepted: &["5m", "1h"],
            default: Some(json!("")),
            description: "How long the API keeps a conversation in its cache after each \
                          request. 1h costs more to write. Empty, 5m.",
            ..Choice::default()
        },
        Choice {
            name: "service_tier",
            accepted: &["auto", "standard_only"],
            default: Some(json!("")),
            description: "Whether requests use the Priority Tier an organization committed to: \
                          auto, when there is any left, or standard_only. Empty, auto.",
            ..Choice::default()
        },
        Choice {
            name: "parallel_tools",
            kind: Type::Boolean,
            default: Some(json!(true)),
            description: "Whether the model can call several tools at once",
            ..Choice::default()
        },
        Choice {
            name: "web_search",
            kind: Type::Boolean,
            default: Some(json!(false)),
            description: "Whether the model can search the web. Anthropic runs the searches, \
                          and bills them as its prices say.",
            ..Choice::default()
        },
        Choice {
            name: "web_fetch",
            kind: Type::Boolean,
            default: Some(json!(false)),
            description: "Whether the model can read the pages whose address is in the \
                          conversation, or was in a search. Anthropic brings them.",
            ..Choice::default()
        },
        Choice {
            name: "web_max_uses",
            kind: Type::Number,
            default: Some(json!(0)),
            description: "How many times an answer can search the web, and how many pages it \
                          can read. 0, no limit.",
            ..Choice::default()
        },
        Choice {
            name: "web_fetch_tokens",
            kind: Type::Number,
            default: Some(json!(PAGE)),
            description: "About how many tokens of each page the model reads at most. 0, no \
                          limit: a long page can then fill most of the context.",
            ..Choice::default()
        },
    ];

    own.into_iter().chain(web::choices()).collect()
}
