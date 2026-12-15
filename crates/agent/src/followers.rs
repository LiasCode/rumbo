use std::sync::Arc;

use rumbo_core::{Event, Observer};
use rumbo_frontend::Run;
use rumbo_provider::{Listener, Report};
use rumbo_session::Recorder;

/// The two that follow a run: the recorder, which keeps it in its session,
/// and the run of the front end, which shows it to a person. The loop and
/// the provider layer each report to one follower, so both are told
/// through this.
pub(crate) struct Followers {
    pub recorder: Recorder,
    pub run: Arc<Run>,
}

impl Observer for Followers {
    /// The recorder is told first, so what a person is told happened is
    /// already kept: a steer is answered once it is in the session.
    fn event(&self, event: Event<'_>) {
        self.recorder.event(event);
        self.run.event(event);
    }
}

impl Listener for Followers {
    fn report(&self, report: Report<'_>) {
        self.recorder.report(report);
        self.run.report(report);

        // What a request did not read from the cache costs as new input.
        if let Report::Answered { usage, .. } = report
            && let Some(miss) = self.recorder.missed(usage)
        {
            self.run.event(Event::Notice(&miss));
        }
    }
}
