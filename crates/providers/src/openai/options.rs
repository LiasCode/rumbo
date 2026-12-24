//! What can be chosen for the requests of OpenAI's two APIs. A server is
//! sent only what was chosen, since many know a few of these alone.

use rumbo_serve::wire::{Choice, Function, Kind as Type, Listed, Listing};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::search::{self, Search};

/// The function that lists the efforts there are.
pub const EFFORTS: &str = "efforts";

/// The efforts the APIs have, from the least on.
const ALL_EFFORTS: &[(&str, &str)] = &[
    ("none", "no reasoning, for the quickest answers"),
    ("minimal", "hardly any, on the first GPT-5 models"),
    ("low", "quick, for simple tasks"),
    ("medium", "a balance of speed and depth"),
    ("high", "for complex problems"),
    ("xhigh", "for harder ones"),
    ("max", "all the model can, for the hardest"),
];

/// The options of a request. The server decides on each that is empty.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub effort: String,
    pub reasoning_mode: String,
    pub reasoning_context: String,
    pub reasoning_summary: String,
    pub verbosity: String,
    pub service_tier: String,
    pub cache_ttl: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    pub parallel_tools: bool,
    #[serde(flatten)]
    pub search: Search,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            effort: String::new(),
            reasoning_mode: String::new(),
            reasoning_context: String::new(),
            reasoning_summary: String::new(),
            verbosity: String::new(),
            service_tier: String::new(),
            cache_ttl: String::new(),
            temperature: None,
            top_p: None,
            parallel_tools: true,
            search: Search::default(),
        }
    }
}

impl Options {
    /// What a request says of the tools: that the model calls one at a
    /// time, or nothing, since it is a server's to call several.
    pub fn parallel(&self, has_tools: bool) -> Option<bool> {
        (has_tools && !self.parallel_tools).then_some(false)
    }

    /// How long the cache holds a conversation, as the models from GPT-5.6
    /// on are told it.
    pub fn cache_options(&self) -> Option<CacheOptions<'_>> {
        let ttl = self.cache_ttl.as_str();

        (!ttl.is_empty() && self.cache_retention().is_empty()).then_some(CacheOptions { ttl })
    }

    /// The same, as the models before those are told it, which have times
    /// of their own.
    pub fn cache_retention(&self) -> &str {
        match self.cache_ttl.as_str() {
            before @ ("in_memory" | "24h") => before,
            _ => "",
        }
    }
}

#[derive(Serialize)]
pub struct CacheOptions<'a> {
    ttl: &'a str,
}

pub fn choices() -> Vec<Choice> {
    let own = vec![
        effort(),
        Choice {
            name: "reasoning_mode",
            accepted: &["standard", "pro"],
            default: Some(json!("")),
            description: "How a reasoning model works, with the Responses API: pro does more \
                          work for a better answer, on the models that have it. Empty, \
                          standard.",
            ..Choice::default()
        },
        reasoning_context(),
        reasoning_summary(),
        verbosity(),
        Choice {
            name: "service_tier",
            accepted: &[
                "auto",
                "default",
                "flex",
                "fast",
                "ultrafast",
                "priority",
                "scale",
            ],
            default: Some(json!("")),
            description: "How requests are served: flex, cheaper and slower; default; fast, \
                          which priority also names, or ultrafast, quicker and at a higher \
                          price; scale, with the capacity you reserved; or auto, as your \
                          project says. Empty, auto.",
            ..Choice::default()
        },
        Choice {
            name: "cache_ttl",
            accepted: &["30m", "12h", "in_memory", "24h"],
            default: Some(json!("")),
            description: "How long the server keeps a conversation in its cache: 30m, or 12h, \
                          which costs more to write, from GPT-5.6 on; in_memory or 24h on the \
                          models before it. Empty, the model's own default applies.",
            ..Choice::default()
        },
        Choice {
            name: "temperature",
            kind: Type::Number,
            default: Some(json!("")),
            description: "How much the answers vary, from 0 to 2. Reasoning models do not take \
                          it. Empty, the model's own default applies.",
            ..Choice::default()
        },
        Choice {
            name: "top_p",
            kind: Type::Number,
            default: Some(json!("")),
            description: "The share of the likeliest words the model picks from, from 0 to 1. \
                          Reasoning models do not take it. Empty, the model's own default \
                          applies.",
            ..Choice::default()
        },
        parallel_tools(),
    ];

    own.into_iter().chain(search::choices()).collect()
}

/// The efforts there are depend on the model, so any is taken: the server
/// refuses one its model does not have.
pub fn effort() -> Choice {
    Choice {
        name: "effort",
        values: EFFORTS,
        default: Some(json!("")),
        description: "How much a reasoning model thinks. Each model takes some of the efforts. \
                      Empty, the model's own default applies.",
        ..Choice::default()
    }
}

pub fn reasoning_context() -> Choice {
    Choice {
        name: "reasoning_context",
        accepted: &["auto", "current_turn", "all_turns"],
        default: Some(json!("")),
        description: "The earlier reasoning a model goes on from, with the Responses API: \
                      all_turns, all it wrote; current_turn, that of the task in progress; or \
                      auto. Empty, auto, which the model decides.",
        ..Choice::default()
    }
}

pub fn reasoning_summary() -> Choice {
    Choice {
        name: "reasoning_summary",
        accepted: &["auto", "concise", "detailed"],
        default: Some(json!("")),
        description: "Shows what a reasoning model thinks while it works, as a summary, with \
                      the Responses API: auto is the most detailed one the model has. Empty, \
                      it is not shown.",
        ..Choice::default()
    }
}

pub fn verbosity() -> Choice {
    Choice {
        name: "verbosity",
        accepted: &["low", "medium", "high"],
        default: Some(json!("")),
        description: "How long the answers are. Empty, the model's own default applies.",
        ..Choice::default()
    }
}

pub fn parallel_tools() -> Choice {
    Choice {
        name: "parallel_tools",
        kind: Type::Boolean,
        default: Some(json!(true)),
        description: "Whether the model can call several tools at once",
        ..Choice::default()
    }
}

/// Lists the efforts, for whoever chooses one.
pub fn lister() -> Function {
    Function {
        name: EFFORTS,
        description: "List the efforts there are".into(),
        lists: true,
        ..Function::default()
    }
}

/// The efforts there are, but for those `without`, which no model of the
/// server has.
pub fn efforts(without: &[&str]) -> Listed {
    let values = ALL_EFFORTS
        .iter()
        .filter(|(value, _)| !without.contains(value))
        .map(|(value, description)| Listing {
            value: value.to_string(),
            description: description.to_string(),
            ..Listing::default()
        });

    Listed {
        values: values.collect(),
    }
}

/// Whether a request can ask for an effort.
pub fn is_effort(name: &str) -> bool {
    ALL_EFFORTS.iter().any(|(value, _)| *value == name)
}
