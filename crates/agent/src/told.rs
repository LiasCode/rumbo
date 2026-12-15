use rumbo_frontend::{Past, SOURCE_HOST, Status};
use rumbo_session::{Ending, Told};

/// What a session tells of its past, in the words the front end protocol
/// has for it. The sessions and the front ends do not know each other, so
/// this is where one's history becomes the other's.
pub(crate) fn past(told: Told) -> Past {
    match told {
        Told::Context { sections } => Past::Context { sections },

        Told::Objective(said) => Past::Objective {
            text: said.text,
            files: said.files,
        },

        Told::Steer(said) => Past::Steer {
            text: said.text,
            files: said.files,
        },

        Told::Text(text) => Past::Text(text),
        Told::ToolStarted { name, args } => Past::ToolStarted { name, args },

        Told::ToolFinished {
            name,
            result,
            failed,
        } => Past::ToolFinished {
            name,
            result,
            failed,
        },

        Told::Turn {
            usage,
            context,
            window,
        } => Past::Turn {
            usage,
            context,
            window,
        },

        Told::Log(text) => Past::Log {
            text,
            source: SOURCE_HOST,
        },

        Told::Ended { ending, took } => {
            let (status, text) = match ending {
                Ending::Done => (Status::Done, String::new()),
                Ending::Failed(why) => (Status::Failed, why),
                Ending::Cancelled => (Status::Cancelled, String::new()),
            };

            Past::Ended { status, text, took }
        }
    }
}
