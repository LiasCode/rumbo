//! What a provider was sent for a turn of a stored session, rebuilt from
//! the entries before its answer with the code that sends requests. It is
//! the proof that a session reproduces what the model was sent.

use rumbo_core::{Conversation, Message};
use rumbo_provider::CompleteParams;
use rumbo_session::{Entry, Record, build, summarize};

use crate::compaction::{SHED, without_last_step};
use crate::functions::words;

/// The request of a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    /// The turn, counted from 1.
    pub turn: u64,
    /// The params of the `complete` the provider was sent, as JSON.
    pub params: String,
    /// Whether the session kept the limit on the answer the request set. A
    /// rumbo from before that was kept left nothing of it.
    pub kept_limit: bool,
}

/// Rebuilds the request of a turn, or of the last one. Every request that
/// was answered is a turn: the model's answers, and the summaries that
/// replaced a conversation.
pub fn request(entries: &[Entry], turn: Option<u64>) -> Result<Sent, String> {
    let turns = summarize(entries).requests;
    let turn = turn.unwrap_or(turns);

    let answered =
        |entry: &Entry| matches!(entry.record, Record::Assistant(_) | Record::Compaction(_));

    let index = turn.checked_sub(1).and_then(|before| {
        entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| answered(entry))
            .nth(usize::try_from(before).ok()?)
            .map(|(index, _)| index)
    });

    let Some(index) = index else {
        return Err(match turns {
            0 => "it has no turns yet".to_string(),
            turns => format!("it has no turn {turn}; they go from 1 to {turns}"),
        });
    };

    let state = build(&entries[..index]);
    let messages = state.conversation.messages();

    let written = |model: &str, messages: &[Message], max_tokens, options| {
        CompleteParams {
            model,
            system: &state.system.text,
            messages,
            tools: &state.system.tools,
            max_tokens,
            options,
        }
        .written()
        .map_err(words)
    };

    let (params, version) = match &entries[index].record {
        Record::Assistant(answer) => (
            written(
                &answer.model,
                messages,
                answer.max_tokens,
                answer.options.as_ref(),
            )?,
            &answer.version,
        ),

        Record::Compaction(summary) => {
            // One made because a request did not fit was asked for without
            // the step that did not, and its text says so.
            let summarized = if summary.text.ends_with(SHED) {
                without_last_step(messages).unwrap_or_default()
            } else {
                messages
            };

            let mut asked = Conversation::from(summarized.to_vec());

            asked.say(summary.prompt.as_str());

            (
                written(
                    &summary.model,
                    asked.messages(),
                    summary.max_tokens,
                    summary.options.as_ref(),
                )?,
                &summary.version,
            )
        }

        _ => return Err("it has no such turn".to_string()),
    };

    Ok(Sent {
        turn,
        params,
        kept_limit: !version.is_empty(),
    })
}
