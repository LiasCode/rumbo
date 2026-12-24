//! What the web tools of the services have in common. A model uses them
//! where it runs, so what it finds there does not pass by the host.

use rumbo_serve::wire::Choice;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Where a model can look on the web, and for whom.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Reach {
    /// The sites it keeps to, separated by commas.
    pub web_domains: String,
    /// The sites it stays out of, separated by commas.
    pub web_blocked_domains: String,
    /// The country of the person, by its code of two letters.
    pub web_country: String,
}

/// The sites, as the services are told them.
#[derive(Serialize)]
pub struct Domains<'a> {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    allowed_domains: Vec<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    blocked_domains: Vec<&'a str>,
}

/// Where the person is, as the services are told it.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Location<'a> {
    Approximate {
        #[serde(skip_serializing_if = "str::is_empty")]
        country: &'a str,
    },
}

impl Reach {
    pub fn domains(&self) -> Domains<'_> {
        Domains {
            allowed_domains: listed(&self.web_domains),
            blocked_domains: listed(&self.web_blocked_domains),
        }
    }

    pub fn location(&self) -> Location<'_> {
        Location::Approximate {
            country: &self.web_country,
        }
    }
}

impl Domains<'_> {
    pub fn is_empty(&self) -> bool {
        self.allowed_domains.is_empty() && self.blocked_domains.is_empty()
    }
}

/// The names in a text that separates them with commas.
fn listed(names: &str) -> Vec<&str> {
    names
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect()
}

pub fn choices() -> Vec<Choice> {
    vec![
        Choice {
            name: "web_domains",
            default: Some(json!("")),
            description: "The only sites the model looks in, separated by commas, such as \
                          docs.rs,go.dev. Empty, all of them.",
            ..Choice::default()
        },
        Choice {
            name: "web_blocked_domains",
            default: Some(json!("")),
            description: "The sites the model does not look in, separated by commas",
            ..Choice::default()
        },
        Choice {
            name: "web_country",
            default: Some(json!("")),
            description: "Your country, for what a search finds near you: its code of two \
                          letters, such as ES. Empty, the service is not told.",
            ..Choice::default()
        },
    ]
}

/// How a person is told that the model searched the web.
pub fn searched(query: &str) -> String {
    format!("web search: {query}\n")
}

/// How a person is told that the model read a page.
pub fn opened(address: &str) -> String {
    format!("web page: {address}\n")
}
