//! What can be chosen for the requests of the Messages API. What a request
//! says besides, such as when to stop or which tool to call, is the
//! harness's to decide.

use rumbo_serve::wire::{Choice, Kind as Type};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

/// The thinking that takes a budget.
pub const ENABLED: &str = "enabled";

pub const THINKINGS: &[&str] = &["adaptive", "between_tools", "disabled", ENABLED];

/// The options of a request. The API decides on each that is empty.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub effort: String,
    pub thinking: String,
    /// The tokens to think with, when the thinking takes a budget.
    pub thinking_budget: u32,
    pub speed: String,
    /// The models that answer in place of one that declines.
    pub fallback: String,
    pub task_budget: u32,
    pub cache_ttl: String,
    pub service_tier: String,
    pub parallel_tools: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            effort: String::new(),
            thinking: String::new(),
            thinking_budget: 0,
            speed: String::new(),
            fallback: String::new(),
            task_budget: 0,
            cache_ttl: String::new(),
            service_tier: String::new(),
            parallel_tools: true,
        }
    }
}

pub fn choices() -> Vec<Choice> {
    vec![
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
    ]
}
