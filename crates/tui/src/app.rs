use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::time::Duration;

use crossterm::event::{
    Event as Pressed, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::style::Color;
use rumbo_client::wire::{self, Attached, Described, Event, Item, RunParams};
use rumbo_client::{Error, Listener, Speaker, Tally, open};
use rumbo_jsonrpc::{self as jsonrpc, Incoming};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until};

use crate::commands::{self, Command, Commands, Given, Own, Source, listed, worded};
use crate::composer::{Composer, edit};
use crate::conversation::Conversation;
use crate::editor;
use crate::files::{self, Picker};
use crate::menu::{Menu, Search};
use crate::review::{Action, Review};
use crate::screen::Screen;
use crate::sessions::{Finder, Sessions, To};
use crate::text::{Line, Style, clean, fold};

/// What this front end is called.
pub(crate) const NAME: &str = "tui";

/// The least time between two drawings, so a model that answers fast does
/// not keep the terminal busy.
const FRAME: Duration = Duration::from_millis(16);

/// How often what says that something works moves.
const BEAT: Duration = Duration::from_millis(100);

const BEATS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// How many rows the mouse's wheel moves the conversation at a time.
const WHEEL: isize = 3;

const ACCENT: Style = Style::color(Color::Cyan);
const ASKING: Style = Style {
    bold: true,
    ..Style::color(Color::Yellow)
};

/// The function of the host that makes a branch of its session.
const BRANCH: &str = "branch";

const KEYS: &str = "\
enter          send it; while it works, tell it something more
alt+enter      a new line; also shift+enter, ctrl+j, or \\ before enter
up, down       what you asked before
ctrl+f         find text in a snapshot of the conversation, including tool output
ctrl+n         review lines; u/U next/previous user message, e/E next/previous error
               / search, n/N next/previous match, enter jump, esc return
               v select lines, y copy via OSC 52 if supported by your terminal
ctrl+r         search previous messages; enter to edit, esc to cancel
ctrl+z, ctrl+y undo and redo draft edits
ctrl+p         show or fold long pastes
@              find project files; tab inserts a relative path
ctrl+t         show or hide reported token totals
ctrl+g         open the draft in $EDITOR when idle
tab            complete a command or a value
pgup, pgdn     go through the conversation, as the mouse's wheel does
ctrl+home      go to its start; ctrl+end, to its end
esc            stop what is in progress, or close the list
ctrl+c         clear what is written, stop what is in progress, or leave
ctrl+d         leave
ctrl+l         draw it all again
ctrl+o         cycle tool output: normal, expanded, compact
click          expand or collapse a tool result

to select text with the mouse, hold shift (option, on macOS)";

/// The terminal, as the front end uses it.
pub struct Terminal<O> {
    /// Where what is shown is written.
    pub out: O,
    /// How many columns and rows it has.
    pub size: (u16, u16),
    /// What the person does there.
    pub events: mpsc::Receiver<Pressed>,
}

/// Is the front end of the host that writes `reader` and reads `writer`,
/// and then of those of the `sessions` the person goes to, until the person
/// leaves or the host does, and returns the exit code of the program.
pub async fn run<S, O>(
    reader: S::Reader,
    writer: S::Writer,
    terminal: Terminal<O>,
    sessions: &mut S,
) -> Result<i32, Error>
where
    S: Sessions,
    O: Write,
{
    run_with_editor(reader, writer, terminal, sessions, None).await
}

pub(crate) async fn run_with_editor<S, O>(
    reader: S::Reader,
    writer: S::Writer,
    terminal: Terminal<O>,
    sessions: &mut S,
    editor: Option<editor::Editor>,
) -> Result<i32, Error>
where
    S: Sessions,
    O: Write,
{
    let (mut listener, speaker, attached) = open(reader, writer, NAME).await?;

    let Terminal {
        out,
        size,
        mut events,
    } = terminal;

    let mut app = App::new(speaker, Screen::new(out, size)?, sessions, &attached);

    app.begin(&attached).await?;

    let mut beats = interval(BEAT);
    let mut next = Instant::now();

    beats.set_missed_tick_behavior(MissedTickBehavior::Skip);

    let ended = loop {
        if app.stale && Instant::now() >= next {
            app.draw()?;
            next = Instant::now() + FRAME;
        }

        tokio::select! {
            message = listener.next() => match message {
                Ok(message) => app.heard(message).await?,
                Err(Error::Closed) if app.leaving => break Ok(0),
                Err(error) => break Err(error),
            },

            pressed = events.recv() => {
                let Some(pressed) = pressed else {
                    break Ok(0);
                };

                if editor::requested(&pressed) && let Some(editor) = &editor {
                    app.external_editor(editor).await?;
                } else if app.pressed(pressed).await? {
                    break Ok(0);
                }
            }

            _ = app.files.ready() => {
                if files::reference(app.composer.text()).is_some() {
                    app.suggest().await?;
                    app.stale = true;
                } else {
                    app.files.clear();
                }
            }

            _ = sleep_until(next), if app.stale => {}

            _ = beats.tick(), if app.is_working() => {
                app.beat += 1;
                app.stale = true;
            }
        }

        if let Some(to) = app.going.take() {
            match app.reach(&to).await? {
                // Dropping both ends of its connection is what ends the
                // host of the session that is left.
                Ok((heard, speaker, attached)) => {
                    listener = heard;
                    app = app.elsewhere(speaker, &attached);
                    app.begin(&attached).await?;
                }

                Err(why) => app.conversation.error(&why),
            }
        }
    };

    app.leave()?;

    ended
}

/// What a request was sent for, to know what its answer is.
enum Sent {
    Run {
        /// What the person asked, to give it back when it is refused.
        objective: Option<String>,
    },
    Steer(String),
    Describe,
    History,
    Recall,
    /// A command the person wrote.
    Command(Command),
    /// The values a parameter takes.
    Values(String),
}

/// Something in progress, which the person can stop.
struct Working {
    /// The id of its request.
    id: i64,
    /// What is said of it.
    name: String,
    since: Instant,
}

/// Something the person is asked, which waits for what they answer.
struct Question {
    text: String,
    secret: bool,
    asks: Asks,
}

enum Asks {
    /// The host, with the id of its request, for a run or a function in
    /// progress.
    Host {
        id: i64,
        run: Option<i64>,
        invoke: Option<i64>,
    },
    /// This front end, before it does what cannot be undone.
    Sure(Sure),
}

/// What is done once the person is sure.
enum Sure {
    Call(Box<Command>, Value),
    Go(To),
}

/// The values a parameter takes, once they were asked for.
enum Values {
    Waiting,
    Known(Vec<Item>),
    /// There are none, and why.
    Failed(String),
}

/// A connection that was opened: both its ends, and what the host said it
/// is attached to.
type Opened<S> = (
    Listener<<S as Sessions>::Reader>,
    Speaker<<S as Sessions>::Writer>,
    Attached,
);

struct App<'a, S: Sessions, O: Write> {
    speaker: Speaker<S::Writer>,
    screen: Screen<O>,
    sessions: &'a mut S,
    /// Whether what is drawn is not what there is.
    stale: bool,
    beat: usize,

    /// What the host offers, which does not change.
    functions: Vec<wire::Function>,
    commands: Commands,
    provider: String,
    model: String,
    session: Option<String>,
    /// The directory the session works in.
    dir: String,
    tally: Tally,
    show_tokens: bool,
    has_usage: bool,
    files: Picker,

    conversation: Conversation,
    composer: Composer,
    search: Option<Search>,
    finder: Option<Finder>,
    review: Option<Review>,
    help: Option<Conversation>,
    menu: Option<Menu>,
    /// What is said of what is being written.
    hint: Option<String>,
    /// Whether the person closed the menu of what is written now.
    closed: bool,
    values: HashMap<String, Values>,

    /// What the person asked before, the most recent first, which of it is
    /// shown, and what they were writing when they went to look.
    asked: Vec<String>,
    recalled: Option<usize>,
    draft: Composer,

    questions: VecDeque<Question>,
    /// What the person answers to the first of them.
    reply: Composer,

    sent: HashMap<i64, Sent>,
    run: Option<Working>,
    called: Vec<Working>,

    /// Whether the person was told that the same key leaves.
    warned: bool,
    /// Whether the host was asked to end.
    leaving: bool,
    /// Where the person goes from this session.
    going: Option<To>,
}

impl<'a, S: Sessions, O: Write> App<'a, S, O> {
    fn new(
        speaker: Speaker<S::Writer>,
        screen: Screen<O>,
        sessions: &'a mut S,
        attached: &Attached,
    ) -> Self {
        let conversation = Conversation::new(screen.width());

        Self {
            speaker,
            screen,
            sessions,
            stale: true,
            beat: 0,
            functions: attached.functions.clone(),
            commands: Commands::new(&attached.functions, &Described::default()),
            provider: attached.provider.clone(),
            model: attached.model.clone(),
            session: attached.session.clone(),
            dir: attached.dir.clone(),
            tally: Tally::default(),
            show_tokens: false,
            has_usage: false,
            files: Picker::new(&attached.dir),
            conversation,
            composer: Composer::draft(),
            search: None,
            finder: None,
            review: None,
            help: None,
            menu: None,
            hint: None,
            closed: false,
            values: HashMap::new(),
            asked: Vec::new(),
            recalled: None,
            draft: Composer::draft(),
            questions: VecDeque::new(),
            reply: Composer::default(),
            sent: HashMap::new(),
            run: None,
            called: Vec::new(),
            warned: false,
            leaving: false,
            going: None,
        }
    }

    /// Shows the session of another host, on the same terminal. How the
    /// person has things shown stays; the rest was of the session left.
    fn elsewhere(self, speaker: Speaker<S::Writer>, attached: &Attached) -> Self {
        let detail = self.conversation.written.detail;
        let mut app = Self::new(speaker, self.screen, self.sessions, attached);

        app.show_tokens = self.show_tokens;
        app.conversation.written.detail = detail;

        app
    }

    /// Opens the session the person goes to, or says why it cannot be.
    async fn reach(&mut self, to: &To) -> Result<Result<Opened<S>, String>, Error> {
        self.hint = Some("opening the session…".to_string());
        self.draw()?;
        self.hint = None;
        self.stale = true;

        let (reader, writer) = match self.sessions.open(to).await {
            Ok(ends) => ends,
            Err(why) => return Ok(Err(why)),
        };

        Ok(open(reader, writer, NAME)
            .await
            .map_err(|error| error.to_string()))
    }

    /// Goes to another session, once the person is sure when something is
    /// in progress in this one, which ends with it.
    fn go(&mut self, to: To) {
        if !self.is_working() {
            self.going = Some(to);

            return;
        }

        self.questions.push_back(Question {
            text: "Going to another session stops what is in progress in this one.".to_string(),
            secret: false,
            asks: Asks::Sure(Sure::Go(to)),
        });
    }

    /// Has the person look for a session, or says why they cannot.
    fn find(&mut self) {
        match self.sessions.list(Some(&self.dir)) {
            Ok(listed) => self.finder = Some(Finder::new(listed)),
            Err(why) => self.conversation.error(&why),
        }
    }

    /// Takes a key while the person looks for a session.
    fn finding(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);

        let Some(finder) = &mut self.finder else {
            return;
        };

        match key.code {
            KeyCode::Esc => self.finder = None,
            KeyCode::Char('c') if control => self.finder = None,
            KeyCode::Up => finder.previous(),
            KeyCode::Down => finder.next(),

            KeyCode::Tab => {
                let everywhere = !finder.everywhere;
                let dir = (!everywhere).then_some(self.dir.as_str());

                match self.sessions.list(dir) {
                    Ok(listed) => finder.look(everywhere, listed),

                    Err(why) => {
                        self.finder = None;
                        self.conversation.error(&why);
                    }
                }
            }

            KeyCode::Enter => {
                let Some(id) = finder.chosen().map(|chosen| chosen.id.clone()) else {
                    return;
                };

                self.finder = None;

                if self.session.as_ref() != Some(&id) {
                    self.go(To::Stored(id));
                }
            }

            _ => {
                if edit(&mut finder.query, key) {
                    finder.selected = 0;
                }
            }
        }
    }

    /// Says what it is attached to, shows what the session holds, and
    /// starts what the person already asked for.
    async fn begin(&mut self, attached: &Attached) -> Result<(), Error> {
        let title = attached.title.as_ref().map(|title| format!("\n{title}"));

        self.conversation.title(&format!(
            "rumbo in {}{}",
            attached.dir,
            title.unwrap_or_default()
        ));

        self.ask(Sent::Recall, wire::RECALL, &json!({})).await?;

        // It is answered before the run starts, so the past comes first.
        if attached.session.is_some() {
            self.ask(Sent::History, wire::HISTORY, &json!({})).await?;
        }

        if attached.resume {
            self.resume().await?;
        } else if let Some(objective) = attached.objective.as_ref().filter(|text| !text.is_empty())
        {
            self.keep(objective);
            self.start(objective.clone()).await?;
        } else if attached.model.is_empty() {
            self.conversation
                .notice("no model is chosen yet: /use chooses one");
        }

        // What the provider and the extensions offer takes starting them.
        self.ask(Sent::Describe, wire::DESCRIBE, &json!({})).await
    }

    fn is_working(&self) -> bool {
        self.run.is_some() || !self.called.is_empty()
    }

    /// Sends a request, and keeps what it is for.
    async fn ask(&mut self, sent: Sent, method: &str, params: &Value) -> Result<(), Error> {
        let id = self.speaker.request(method, params).await?;

        self.sent.insert(id, sent);

        Ok(())
    }

    async fn start(&mut self, objective: String) -> Result<(), Error> {
        self.conversation.said(&objective, &[]);

        let params = RunParams {
            objective: Some(&objective),
            ..RunParams::default()
        };

        let id = self.speaker.request(wire::RUN, &params).await?;

        self.started(id, Some(objective));

        Ok(())
    }

    async fn resume(&mut self) -> Result<(), Error> {
        let params = RunParams {
            resume: true,
            ..RunParams::default()
        };

        let id = self.speaker.request(wire::RUN, &params).await?;

        self.started(id, None);

        Ok(())
    }

    fn started(&mut self, id: i64, objective: Option<String>) {
        self.sent.insert(id, Sent::Run { objective });

        self.run = Some(Working {
            id,
            name: "working".to_string(),
            since: Instant::now(),
        });
    }

    /// Takes a message of the host.
    async fn heard(&mut self, message: Incoming) -> Result<(), Error> {
        self.stale = true;

        match (message.id, message.method.as_deref()) {
            (None, Some(wire::EVENT)) => {
                if let Some(event) = message.params::<Event>() {
                    self.happened(event, true);
                }
            }

            (Some(id), Some(wire::ASK)) => {
                let ask = message.params::<wire::Ask>().unwrap_or_default();

                self.question(id, ask).await?;
            }

            (Some(id), Some(method)) => {
                let why = format!("{NAME} does not answer {method}");

                self.speaker
                    .refuse(id, jsonrpc::METHOD_NOT_FOUND, &why)
                    .await?;
            }

            (Some(id), None) => {
                let Some(sent) = self.sent.remove(&id) else {
                    return Ok(());
                };

                let result = match message.error {
                    Some(failure) => Err(failure.message),

                    None => Ok(message
                        .result
                        .and_then(|result| serde_json::from_str(result.get()).ok())
                        .unwrap_or_default()),
                };

                self.answered(id, sent, result).await?;
            }

            _ => {}
        }

        Ok(())
    }

    /// Takes the host's answer to the request `id`.
    async fn answered(
        &mut self,
        id: i64,
        sent: Sent,
        result: Result<Value, String>,
    ) -> Result<(), Error> {
        match sent {
            Sent::Run { objective } => self.ended(id, objective, result),

            Sent::Steer(text) => {
                // It never will be told, so it is the person's again.
                if let Err(why) = result {
                    self.conversation.error(&format!("it was not told: {why}"));
                    self.give_back(text);
                }
            }

            // A host without it, or a provider that does not start, leaves
            // the commands there are. The run that needs it says why.
            Sent::Describe => {
                if let Ok(described) = result {
                    self.commands = Commands::new(&self.functions, &read(described));
                    self.suggest().await?;
                }
            }

            Sent::Recall => {
                if let Ok(recalled) = result {
                    for before in read::<wire::Recalled>(recalled).asked {
                        if !self.asked.contains(&before) {
                            self.asked.push(before);
                        }
                    }
                }
            }

            Sent::History => match result {
                Ok(history) => {
                    for event in read::<wire::History>(history).events {
                        self.happened(event, false);
                    }

                    self.conversation.stop_calls();
                }

                Err(why) => self
                    .conversation
                    .error(&format!("the session could not be shown: {why}")),
            },

            Sent::Values(key) => {
                let values = match result {
                    Ok(answer) => Values::Known(read::<wire::Answer>(answer).values),
                    Err(why) => Values::Failed(why),
                };

                self.values.insert(key, values);
                self.suggest().await?;
            }

            Sent::Command(command) => self.called(id, &command, result).await?,
        }

        Ok(())
    }

    /// Takes the end of the run `id`.
    fn ended(&mut self, id: i64, objective: Option<String>, result: Result<Value, String>) {
        self.run = None;
        self.over(|run, _| run == Some(id));
        self.conversation.end_text();
        self.conversation.stop_calls();

        let result = match result {
            Ok(result) => read::<wire::RunResult>(result),

            Err(why) => {
                self.conversation.error(&why);

                if let Some(objective) = objective {
                    self.give_back(objective);
                }

                return;
            }
        };

        self.session = result.session.or_else(|| self.session.take());
        self.closed_as(&result.status, result.error.as_deref().unwrap_or_default());
    }

    /// Says how a run ended, when it was not by finishing.
    fn closed_as(&mut self, status: &str, why: &str) {
        match status {
            wire::STATUS_DONE => {}
            wire::STATUS_CANCELLED => self.conversation.notice("stopped"),
            _ if why.is_empty() => self.conversation.error("the run failed"),
            _ => self.conversation.error(why),
        }
    }

    /// Takes what a command answered.
    async fn called(
        &mut self,
        id: i64,
        command: &Command,
        result: Result<Value, String>,
    ) -> Result<(), Error> {
        self.called.retain(|called| called.id != id);
        self.over(|_, invoke| invoke == Some(id));

        // What was listed before may not be what there is now.
        self.values.clear();

        let result = match result {
            Ok(result) => result,

            Err(why) => {
                self.conversation.error(&why);

                return Ok(());
            }
        };

        if command.source != Source::Host {
            self.conversation.answer(&worded(&result));

            return Ok(());
        }

        let answer: wire::Answer = read(result);
        let mut changed = command.function.group == wire::GROUP_EXTENSION;

        if !answer.text.is_empty() {
            self.conversation.answer(&answer.text);
        } else if answer.values.is_empty() {
            self.conversation.answer("done");
        } else {
            self.conversation.answer(&listed(&answer.values));
        }

        // A branch is another session, which is made to go on in it.
        if command.function.name == BRANCH
            && let Some(made) = answer.values.first()
        {
            self.go(To::Stored(made.value.clone()));
        }

        if let Some(state) = answer.state {
            changed |= state.provider != self.provider;

            self.provider = state.provider;
            self.model = state.model;
            self.session = state.session;
        }

        if changed {
            self.ask(Sent::Describe, wire::DESCRIBE, &json!({})).await?;
        }

        Ok(())
    }

    /// Shows something that happened in a run, now or in the past, or that
    /// a function says while it works.
    fn happened(&mut self, event: Event, live: bool) {
        self.has_usage |= event.usage.is_some();
        self.tally.turn(&event);

        if event.session.is_some() {
            self.session.clone_from(&event.session);
        }

        match event.kind.as_str() {
            wire::EVENT_TEXT if event.invoke.is_some() => self.conversation.answer(&event.text),
            wire::EVENT_TEXT => self.conversation.text(&event.text),
            wire::EVENT_THOUGHT => self.conversation.thought(&event.text),

            wire::EVENT_OBJECTIVE | wire::EVENT_STEER => {
                self.conversation.said(&event.text, &event.files);
            }

            wire::EVENT_CONTEXT => self
                .conversation
                .notice(&format!("context: {}", event.sections.join(", "))),

            wire::EVENT_TOOL_STARTED => {
                self.conversation
                    .tool_started(&event.name, event.args.as_ref(), live)
            }

            wire::EVENT_TOOL_PROGRESS => self.conversation.tool_progress(&event.name, &event.text),

            wire::EVENT_TOOL_FINISHED => {
                self.conversation
                    .tool_finished(&event.name, &event.result, event.failed);
            }

            wire::EVENT_TURN => self.conversation.end_text(),
            wire::EVENT_LOG => self.conversation.notice(&event.text),

            wire::EVENT_ENDED => {
                self.conversation.end_text();
                self.conversation.stop_calls();
                self.closed_as(&event.status, &event.text);
            }

            _ => {}
        }
    }

    /// Puts a question of the host before the person, unless what asks it
    /// is not followed here.
    async fn question(&mut self, id: i64, ask: wire::Ask) -> Result<(), Error> {
        let following = match (ask.invoke, ask.run) {
            (Some(invoke), _) => self.called.iter().any(|called| called.id == invoke),
            (None, Some(run)) => self.run.as_ref().is_some_and(|working| working.id == run),
            (None, None) => false,
        };

        if !following {
            let why = "nobody follows what asks this";

            return self.speaker.refuse(id, jsonrpc::INVALID_PARAMS, why).await;
        }

        let text = match ask.name.as_str() {
            "" => ask.text,
            tool => format!("{tool} asks: {}", ask.text),
        };

        self.questions.push_back(Question {
            text,
            secret: ask.secret,
            asks: Asks::Host {
                id,
                run: ask.run,
                invoke: ask.invoke,
            },
        });

        Ok(())
    }

    /// Takes out the questions of what is over, which wait for nobody.
    fn over(&mut self, ended: impl Fn(Option<i64>, Option<i64>) -> bool) {
        let first = self.questions.len();

        self.questions.retain(|question| match question.asks {
            Asks::Host { run, invoke, .. } => !ended(run, invoke),
            Asks::Sure(..) => true,
        });

        if self.questions.len() != first {
            self.reply.take();
        }
    }

    /// Writes back in the composer what could not be sent, unless the
    /// person is already writing something else.
    fn give_back(&mut self, text: String) {
        if self.composer.is_empty() {
            self.composer.set(text);
        }
    }

    async fn external_editor(&mut self, editor: &editor::Editor) -> Result<(), Error> {
        self.stale = true;
        if self.is_working()
            || !self.questions.is_empty()
            || self.help.is_some()
            || self.search.is_some()
            || self.finder.is_some()
            || self.review.is_some()
        {
            let _ = editor.send(None);
            if self.is_working() {
                self.hint = Some("Wait for the run to finish before opening the editor".to_owned());
            }
            return Ok(());
        }

        self.screen.leave(&[])?;
        crossterm::terminal::disable_raw_mode()?;
        let (reply, result) = tokio::sync::oneshot::channel();
        let _ = editor.send(Some(editor::Request {
            draft: self.composer.text().to_owned(),
            reply,
        }));
        let result = result.await;
        crossterm::terminal::enable_raw_mode()?;
        self.screen.enter()?;
        self.screen.resize(crossterm::terminal::size()?);
        self.conversation.written.resize(self.screen.width());

        match result {
            Ok(Ok(text)) => {
                self.composer.set(text);
                self.changed().await?;
            }
            Ok(Err(error)) => self.hint = Some(format!("Editor: {error}")),
            Err(_) => self.hint = Some("Editor unavailable; draft unchanged".to_string()),
        }
        Ok(())
    }

    /// Takes what the person does, and says whether they leave.
    async fn pressed(&mut self, pressed: Pressed) -> Result<bool, Error> {
        self.stale = true;

        match pressed {
            Pressed::Mouse(mouse) => {
                if self.questions.is_empty()
                    && let Some(review) = &mut self.review
                {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => review.scroll(-WHEEL),
                        MouseEventKind::ScrollDown => review.scroll(WHEEL),
                        _ => {}
                    }
                    return Ok(false);
                }

                let view = self
                    .help
                    .as_mut()
                    .filter(|_| self.questions.is_empty())
                    .unwrap_or(&mut self.conversation);
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        view.written.toggle_at(usize::from(mouse.row))
                    }
                    MouseEventKind::ScrollUp => view.written.scroll(-WHEEL),
                    MouseEventKind::ScrollDown => view.written.scroll(WHEEL),
                    _ => {}
                }

                Ok(false)
            }

            Pressed::Key(key) if key.kind != KeyEventKind::Release => self.key(key).await,

            Pressed::Paste(text) => {
                let text = clean(&text.replace("\r\n", "\n").replace('\r', "\n"));

                if !self.questions.is_empty() {
                    self.reply.insert(text.trim_end_matches('\n'));
                } else if let Some(review) = &mut self.review {
                    review.paste(&text);
                } else if let Some(search) = &mut self.search {
                    search.query.insert(&text);
                    search.selected = 0;
                } else if let Some(finder) = &mut self.finder {
                    finder.query.insert(&text.replace('\n', " "));
                    finder.selected = 0;
                } else if self.help.is_none() {
                    self.composer.paste(&text);
                    self.changed().await?;
                }

                Ok(false)
            }

            Pressed::Resize(columns, rows) => {
                self.screen.resize((columns, rows));
                self.conversation.written.resize(self.screen.width());
                if let Some(help) = &mut self.help {
                    help.written.resize(self.screen.width());
                }

                Ok(false)
            }

            _ => Ok(false),
        }
    }

    async fn key(&mut self, key: KeyEvent) -> Result<bool, Error> {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let warned = std::mem::take(&mut self.warned);

        if self.questions.is_empty() {
            if let Some(review) = &mut self.review {
                let page = self.screen.rows().saturating_sub(3).max(1) as isize;
                match review.key(key, page) {
                    Action::Stay => {}
                    Action::Copy(text) => self.screen.copy(&text)?,
                    Action::Close => self.review = None,
                    Action::Follow => {
                        self.review = None;
                        self.conversation.written.follow();
                    }
                    Action::Jump(piece, line) => {
                        self.review = None;
                        self.conversation.written.jump(piece, line);
                    }
                }
                return Ok(false);
            }

            if let Some(help) = &mut self.help {
                let written = &mut help.written;
                match key.code {
                    KeyCode::Esc | KeyCode::Enter => self.help = None,
                    KeyCode::Char('c') if control => self.help = None,
                    KeyCode::Up => written.scroll(-1),
                    KeyCode::Down => written.scroll(1),
                    KeyCode::PageUp => written.scroll(-written.page()),
                    KeyCode::PageDown => written.scroll(written.page()),
                    KeyCode::Home => written.scroll(isize::MIN),
                    KeyCode::End => written.follow(),
                    _ => {}
                }
                return Ok(false);
            }

            if let Some(search) = &mut self.search {
                match key.code {
                    KeyCode::Esc => self.search = None,
                    KeyCode::Char('c') if control => self.search = None,
                    KeyCode::Up => search.selected = search.selected.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('r') if key.code == KeyCode::Down || control => {
                        if search
                            .matches(&self.asked)
                            .nth(search.selected + 1)
                            .is_some()
                        {
                            search.selected += 1;
                        }
                    }
                    KeyCode::Enter => {
                        let choice = search.matches(&self.asked).nth(search.selected).cloned();
                        if let Some(text) = choice {
                            self.search = None;
                            self.composer.set(text);
                            self.changed().await?;
                        }
                    }
                    _ => {
                        if edit(&mut search.query, key) {
                            search.selected = 0;
                        }
                    }
                }
                return Ok(false);
            }

            if self.finder.is_some() {
                self.finding(key);

                return Ok(false);
            }
        }

        if control && key.code == KeyCode::Char('c') {
            return self.interrupted(warned).await;
        }

        if self.moved(key, control) {
            return Ok(false);
        }

        if !self.questions.is_empty() {
            self.replying(key).await?;

            return Ok(false);
        }

        match key.code {
            KeyCode::Char(letter @ ('f' | 'n')) if key.modifiers == KeyModifiers::CONTROL => {
                self.review = Some(self.conversation.review(letter == 'f'));
            }
            KeyCode::Char('r') if control => self.search = Some(Search::default()),
            KeyCode::Char('p') if control => self.composer.toggle_pastes(),
            KeyCode::Char(letter @ ('z' | 'y')) if control => {
                self.composer.undo(letter == 'y');
                self.changed().await?;
            }
            KeyCode::Char('d') if control && self.composer.is_empty() => return Ok(true),

            KeyCode::Esc => {
                if self.menu.take().is_some()
                    || files::reference(self.composer.text()).is_some() && self.hint.is_some()
                {
                    self.hint = None;
                    self.closed = true;
                } else {
                    self.stop().await?;
                }
            }

            KeyCode::Enter if key.modifiers.is_empty() => self.enter().await?,

            KeyCode::Enter => {
                self.composer.insert("\n");
                self.changed().await?;
            }

            KeyCode::Char('j') if control => {
                self.composer.insert("\n");
                self.changed().await?;
            }

            KeyCode::Tab => self.complete().await?,

            KeyCode::Up => match &mut self.menu {
                Some(menu) => menu.previous(),
                None if self.composer.up() => {}
                None => self.recall(1),
            },

            KeyCode::Down => match &mut self.menu {
                Some(menu) => menu.next(),
                None if self.composer.down() => {}
                None => self.recall(-1),
            },

            _ => {
                if edit(&mut self.composer, key) {
                    self.changed().await?;
                }
            }
        }

        Ok(false)
    }

    /// Takes a key that moves the conversation, or has it drawn again, and
    /// says whether it is one.
    fn moved(&mut self, key: KeyEvent, control: bool) -> bool {
        let written = &mut self.conversation.written;

        match key.code {
            KeyCode::PageUp => written.scroll(-written.page()),
            KeyCode::PageDown => written.scroll(written.page()),
            KeyCode::Home if control => written.scroll(isize::MIN),
            KeyCode::End if control => written.follow(),
            KeyCode::Char('l') if control => self.screen.forget(),
            KeyCode::Char('o') if control => written.cycle_detail(),
            KeyCode::Char('t') if key.modifiers == KeyModifiers::CONTROL => {
                self.show_tokens = !self.show_tokens
            }
            _ => return false,
        }

        true
    }

    /// What Ctrl-C does: the first of these there is something for.
    async fn interrupted(&mut self, warned: bool) -> Result<bool, Error> {
        if !self.questions.is_empty() {
            self.decline().await?;
        } else if !self.composer.is_empty() {
            self.composer.take();
            self.changed().await?;
        } else if self.is_working() {
            self.stop().await?;
        } else if warned {
            return Ok(true);
        } else {
            self.warned = true;
        }

        Ok(false)
    }

    /// Asks the host to stop what started last. What is stopped still ends
    /// by its answer.
    async fn stop(&mut self) -> Result<(), Error> {
        let cancel = match (self.called.last(), &self.run) {
            (Some(called), _) => wire::Cancel {
                invoke: Some(called.id),
                ..wire::Cancel::default()
            },

            (None, Some(run)) => wire::Cancel {
                run: Some(run.id),
                ..wire::Cancel::default()
            },

            (None, None) => return Ok(()),
        };

        self.speaker.notify(wire::CANCEL, &cancel).await
    }

    /// What was written changed, so what goes with it does.
    async fn changed(&mut self) -> Result<(), Error> {
        self.closed = false;
        if self.recalled.take().is_some() {
            self.draft.take();
        }

        self.suggest().await
    }

    /// Keeps what the person asked, to be brought back.
    fn keep(&mut self, asked: &str) {
        self.asked.retain(|before| before != asked);
        self.asked.insert(0, asked.to_string());
    }

    /// Goes to what the person asked before, or back to what they were
    /// writing.
    fn recall(&mut self, step: isize) {
        let now = self.recalled.map_or(-1, |at| at as isize);
        let to = (now + step).clamp(-1, self.asked.len() as isize - 1);

        if to == now {
            return;
        }

        if now < 0 {
            self.draft = std::mem::replace(&mut self.composer, Composer::draft());
        }

        self.recalled = usize::try_from(to).ok();

        match self.recalled {
            Some(at) => self.composer.set(self.asked[at].clone()),
            None => {
                self.composer = std::mem::replace(&mut self.draft, Composer::draft());
                self.composer.move_to_end();
            }
        }

        // A command brought back is not being written, and its list would
        // take the keys that go on to the next.
        self.closed = true;
        self.menu = None;
        self.hint = None;
    }

    /// Finds what can go where the person is writing a command.
    async fn suggest(&mut self) -> Result<(), Error> {
        self.menu = None;
        self.hint = None;

        let text = self.composer.text();

        if self.closed || !self.composer.at_end() {
            return Ok(());
        }

        if let Some((at, typed)) = files::reference(text) {
            let (menu, hint) = self.files.suggest(typed, at);
            self.menu = menu;
            self.hint = Some(hint);
            return Ok(());
        }

        self.files.clear();
        if text.contains('\n') {
            return Ok(());
        }

        let Some(line) = text.strip_prefix('/') else {
            return Ok(());
        };

        if !line.contains(char::is_whitespace) {
            let offered = self.commands.offered().map(|command| Item {
                value: command.name.clone(),
                label: String::new(),
                description: command.function.description.clone(),
            });

            self.menu = Menu::commands(offered, line);

            return Ok(());
        }

        let Some((name, rest)) = commands::written(text) else {
            return Ok(());
        };

        let Some(command) = self.commands.find(name).cloned() else {
            return Ok(());
        };

        let given = Given::read(&command.function, rest);

        let Some((param, at)) = given.writing else {
            return Ok(());
        };

        self.hint = Some(match param.description.as_str() {
            "" => command.usage(),
            about => format!("{}  {}: {about}", command.usage(), param.name),
        });

        let typed = rest[at..].trim_end();
        let at = text.len() - rest.len() + at;

        let fixed = match param.kind.as_str() {
            "boolean" => vec!["true".to_string(), "false".to_string()],
            _ => param.accepted.clone(),
        };

        if !fixed.is_empty() {
            let items = fixed.into_iter().map(|value| Item {
                value,
                ..Item::default()
            });

            self.menu = Menu::of(items, typed, at);

            return Ok(());
        }

        let Some(lists) = self
            .commands
            .function(&command.source, &param.values)
            .cloned()
        else {
            return Ok(());
        };

        // What is listed can depend on what was given before.
        let mut params = serde_json::Map::new();

        for needed in &lists.function.params {
            match given
                .value(&needed.name)
                .filter(|_| needed.name != param.name)
            {
                Some(value) => {
                    params.insert(needed.name.clone(), value.into());
                }

                None if needed.optional => {}
                None => return Ok(()),
            }
        }

        let params = Value::Object(params);
        let key = format!("{} {params}", lists.name);

        match self.values.get(&key) {
            Some(Values::Known(items)) => self.menu = Menu::of(items.clone(), typed, at),
            Some(Values::Failed(why)) => self.hint = Some(why.clone()),
            Some(Values::Waiting) => self.hint = Some(format!("{}  …", command.usage())),

            None => {
                self.hint = Some(format!("{}  …", command.usage()));
                self.values.insert(key.clone(), Values::Waiting);

                let id = self.invoke(&lists, &params).await?;

                self.sent.insert(id, Sent::Values(key));
            }
        }

        Ok(())
    }

    /// Calls a function, and returns the id of the request.
    async fn invoke(&mut self, command: &Command, params: &Value) -> Result<i64, Error> {
        let (target, extension) = match &command.source {
            Source::Own(_) | Source::Host => (wire::TARGET_HOST, None),
            Source::Provider => (wire::TARGET_PROVIDER, None),
            Source::Extension(name) => (wire::TARGET_EXTENSION, Some(name.as_str())),
        };

        let invoke = wire::Invoke {
            target,
            extension,
            name: &command.function.name,
            params,
        };

        self.speaker.request(wire::INVOKE, &invoke).await
    }

    /// Writes what is chosen in the menu, and says whether the command has
    /// all it needs with it.
    fn take_chosen(&mut self) -> Option<bool> {
        let menu = self.menu.as_ref()?;
        let chosen = menu.chosen()?.value.clone();
        let written = format!("{}{chosen}", &self.composer.text()[..menu.at]);
        let (name, rest) = commands::written(&written)?;
        let function = &self.commands.find(name)?.function;

        // A value that ends with a sign waits for what follows it.
        let whole = !chosen.ends_with('=') && Given::read(function, rest).is_whole(function);

        self.composer.set(written);

        Some(whole)
    }

    /// Completes what is written with what is chosen, or with the first
    /// there is, ready for what follows.
    async fn complete(&mut self) -> Result<(), Error> {
        if let Some(menu) = &mut self.menu
            && menu.chosen().is_none()
        {
            menu.next();
        }

        if let Some(menu) = &self.menu
            && menu.file
            && let Some(chosen) = menu.chosen()
        {
            self.composer.complete_path(menu.at, &chosen.value);
            return self.changed().await;
        }

        if self.take_chosen().is_none() {
            return Ok(());
        }

        let text = self.composer.text();

        let more = commands::written(text).is_some_and(|(name, rest)| {
            self.commands.find(name).is_some_and(|command| {
                Given::read(&command.function, rest).takes_more(&command.function)
            })
        });

        // A value that ends with a sign waits for what follows it.
        if more && !text.ends_with('=') {
            self.composer.insert(" ");
        }

        self.changed().await
    }

    async fn enter(&mut self) -> Result<(), Error> {
        if self.files.loading() && !self.closed && files::reference(self.composer.text()).is_some()
        {
            return Ok(());
        }

        // The way to a new line on a terminal that tells no other.
        if self.composer.at_end() && self.composer.text().ends_with('\\') {
            self.composer.backspace();
            self.composer.insert("\n");

            return self.changed().await;
        }

        if let Some(menu) = &mut self.menu {
            if menu.file {
                return self.complete().await;
            }
            let typed = self.composer.text()[menu.at..].trim_end().to_string();

            match menu.chosen().map(|chosen| chosen.value.clone()) {
                Some(chosen) if chosen == typed => {}

                Some(chosen) if menu.at == 1 && !chosen.contains(&typed.to_lowercase()) => {
                    // A fuzzy match needs a second Enter before it can run.
                    return self.complete().await;
                }

                Some(_) => {
                    if self.take_chosen() != Some(true) {
                        return self.complete().await;
                    }
                }

                // Nothing is taken that was not seen chosen first, but what
                // can be left out is.
                None => {
                    let whole =
                        commands::written(self.composer.text()).is_some_and(|(name, rest)| {
                            self.commands.find(name).is_some_and(|command| {
                                Given::read(&command.function, rest).is_whole(&command.function)
                            })
                        });

                    if !whole {
                        menu.next();

                        return Ok(());
                    }
                }
            }
        }

        self.send().await
    }

    /// Sends what is written: a command, a task, or what the run in
    /// progress is told.
    async fn send(&mut self) -> Result<(), Error> {
        let text = self.composer.text().trim().to_string();

        if text.is_empty() {
            return Ok(());
        }

        // What comes of it is written at the end.
        if !matches!(text.as_str(), "/help" | "/sessions") {
            self.conversation.written.follow();
        }

        let command =
            commands::written(&text).map(|(name, rest)| (name.to_string(), rest.to_string()));

        // What is wrong with a command is said, and it stays to be put
        // right.
        let command = match command {
            None => None,

            Some((name, rest)) => {
                let Some(command) = self.commands.find(&name).cloned() else {
                    self.conversation.error(&format!(
                        "there is no command /{name}; /help says which there are"
                    ));

                    return Ok(());
                };

                // One that lacks what only its name was completed for waits
                // for it.
                if rest.is_empty()
                    && !Given::read(&command.function, "").is_whole(&command.function)
                {
                    self.composer.set(format!("/{name} "));

                    return self.changed().await;
                }

                match Given::read(&command.function, &rest).params(&command) {
                    Ok(params) => Some((command, params)),

                    Err(why) => {
                        self.conversation.error(&why);

                        return Ok(());
                    }
                }
            }
        };

        self.composer.take();
        self.changed().await?;
        self.keep(&text);

        if let Some((command, params)) = command {
            if !matches!(
                command.source,
                Source::Own(Own::Help | Own::New | Own::Sessions)
            ) {
                self.conversation.said(&text, &[]);
            }

            return self.order(command, params).await;
        }

        let Some(run) = &self.run else {
            return self.start(text).await;
        };

        let steer = wire::Steer {
            run: run.id,
            text: &text,
        };

        let id = self.speaker.request(wire::STEER, &steer).await?;

        self.conversation.said(&text, &[]);
        self.sent.insert(id, Sent::Steer(text));

        Ok(())
    }

    /// Does what a command asks, once the person is sure when it cannot be
    /// undone.
    async fn order(&mut self, command: Command, params: Value) -> Result<(), Error> {
        match command.source {
            Source::Own(Own::Help) => {
                self.help();

                return Ok(());
            }

            Source::Own(Own::Continue) if self.run.is_some() => {
                self.conversation.error("a run is in progress already");

                return Ok(());
            }

            Source::Own(Own::Continue) => return self.resume().await,

            Source::Own(Own::New) => {
                let dir = self.dir.clone();

                self.go(To::New { dir });

                return Ok(());
            }

            Source::Own(Own::Sessions) => {
                self.find();

                return Ok(());
            }

            _ => {}
        }

        if !command.function.confirm.is_empty() {
            self.questions.push_back(Question {
                text: command.function.confirm.clone(),
                secret: false,
                asks: Asks::Sure(Sure::Call(Box::new(command), params)),
            });

            return Ok(());
        }

        self.call(command, &params).await
    }

    async fn call(&mut self, command: Command, params: &Value) -> Result<(), Error> {
        const QUIT: &str = "quit";

        self.leaving |= command.source == Source::Host && command.function.name == QUIT;

        let id = self.invoke(&command, params).await?;

        self.called.push(Working {
            id,
            name: command.name.clone(),
            since: Instant::now(),
        });

        self.sent.insert(id, Sent::Command(command));

        Ok(())
    }

    fn help(&mut self) {
        let mut lines = vec![KEYS.to_string(), String::new()];

        let commands: Vec<(String, String)> = self
            .commands
            .offered()
            .map(|command| (command.usage(), command.function.description.clone()))
            .collect();

        let column = commands.iter().map(|(usage, _)| usage.len()).max();

        for (usage, about) in &commands {
            lines.push(format!("{usage:0$}  {about}", column.unwrap_or(0)));
        }

        let mut help = Conversation::new(self.screen.width());
        help.answer(&lines.join("\n"));
        help.view(self.screen.rows().saturating_sub(1));
        help.written.scroll(isize::MIN);
        self.help = Some(help);
    }

    /// Takes a key while the person is asked something.
    async fn replying(&mut self, key: KeyEvent) -> Result<(), Error> {
        let sure = matches!(
            self.questions.front(),
            Some(Question {
                asks: Asks::Sure(..),
                ..
            })
        );

        match key.code {
            KeyCode::Esc => self.decline().await?,

            KeyCode::Char('y') if sure => {
                let question = self.questions.pop_front();

                match question.map(|question| question.asks) {
                    Some(Asks::Sure(Sure::Call(command, params))) => {
                        self.call(*command, &params).await?;
                    }

                    Some(Asks::Sure(Sure::Go(to))) => self.going = Some(to),
                    _ => {}
                }
            }

            KeyCode::Char('n') if sure => self.decline().await?,
            _ if sure => {}

            KeyCode::Enter => {
                let reply = self.reply.take();

                let Some(question) = self.questions.pop_front() else {
                    return Ok(());
                };

                let shown = match question.secret {
                    true => "(not shown)",
                    false => reply.as_str(),
                };

                self.conversation
                    .notice(&format!("{} {shown}", question.text));

                if let Asks::Host { id, .. } = question.asks {
                    self.speaker
                        .answer(id, &wire::Asked { text: &reply })
                        .await?;
                }
            }

            _ => {
                edit(&mut self.reply, key);
            }
        }

        Ok(())
    }

    /// Leaves the question without an answer.
    async fn decline(&mut self) -> Result<(), Error> {
        self.reply.take();

        let Some(question) = self.questions.pop_front() else {
            return Ok(());
        };

        match question.asks {
            Asks::Host { id, .. } => {
                self.conversation
                    .notice(&format!("{} (not answered)", question.text));

                self.speaker
                    .refuse(id, jsonrpc::INVALID_PARAMS, "the person did not answer")
                    .await
            }

            Asks::Sure(Sure::Call(..)) => {
                self.conversation.notice("nothing was done");

                Ok(())
            }

            Asks::Sure(Sure::Go(_)) => {
                self.conversation.notice("still in this session");

                Ok(())
            }
        }
    }

    fn draw(&mut self) -> Result<(), Error> {
        self.stale = false;

        if self.questions.is_empty()
            && let Some(review) = &mut self.review
        {
            let (lines, cursor) = review.draw(self.screen.width(), self.screen.rows());
            self.screen.draw(lines, cursor)?;
            return Ok(());
        }

        if self.questions.is_empty()
            && let Some(help) = &mut self.help
        {
            let height = self.screen.rows().saturating_sub(1);
            let mut lines = help.view(height);
            lines.resize(height, Line::default());
            lines.push(Line::of("  Help · ↑↓ scroll · esc close", ACCENT));
            self.screen.draw(lines, (height, 0))?;

            return Ok(());
        }

        let (mut bottom, (row, column)) = self.bottom();

        // What does not fit is left out from the top: the cursor, which is
        // where the person writes, is at the end.
        let over = bottom.len().saturating_sub(self.screen.rows());

        bottom.drain(..over);

        let height = self.screen.rows() - bottom.len();
        let mut lines = self.conversation.view(height);

        if self.session.is_none()
            && !self.is_working()
            && self.conversation.is_intro()
            && height >= lines.len() + 5
        {
            lines.push(Line::default());
            lines.push(Line::of("  Start a conversation", Style::BOLD));
            for hint in [
                "@ files · / commands · /help shortcuts",
                "ctrl+r history · ctrl+g external editor",
                "ctrl+f search · ctrl+t tokens",
            ] {
                lines.push(Line::of(format!("  {hint}"), Style::DIM));
            }
        }
        lines.resize(height, Line::default());

        let below = self.conversation.written.below();

        if below > 0
            && over == 0
            && let Some(gap) = bottom.first_mut()
        {
            *gap = Line::of(format!("  ↓ {below} more · ctrl+end"), ACCENT);
        }

        lines.append(&mut bottom);

        let cursor = (height + row.saturating_sub(over), column);

        self.screen.draw(lines, cursor)?;

        Ok(())
    }

    /// What is under the conversation, which starts with a blank line, and
    /// where in it the cursor is.
    fn bottom(&self) -> (Vec<Line>, (usize, usize)) {
        let width = self.screen.width();

        // Neither what the person writes nor a list takes so much that the
        // conversation is out of sight.
        let most = (self.screen.rows() / 3).max(1);
        let mut lines = vec![Line::default()];

        if let Some(working) = self.called.last().or(self.run.as_ref()) {
            let activity = match self.called.last() {
                Some(command) => command.name.clone(),
                None => self.conversation.activity(),
            };

            lines.push(
                Line::of(format!("{} ", BEATS[self.beat % BEATS.len()]), ACCENT)
                    .with(activity, Style::PLAIN)
                    .with(
                        format!(" {}s · esc to stop", working.since.elapsed().as_secs()),
                        Style::DIM,
                    ),
            );
        }

        let mut pending: Vec<_> = self
            .sent
            .iter()
            .filter_map(|(id, sent)| match sent {
                Sent::Steer(text) => Some((*id, text)),
                _ => None,
            })
            .collect();
        if !pending.is_empty() {
            pending.sort_by_key(|(id, _)| *id);
            let count = pending.len();
            for (index, (_, text)) in pending.into_iter().take(most.min(3)).enumerate() {
                let preview = clean(&rumbo_client::first_line(text));
                let label = if index == 0 {
                    format!("Pending ({count})")
                } else {
                    format!("  {}", index + 1)
                };
                lines.push(Line::of(format!("  {label} · {preview}"), ASKING));
            }
        }

        if self.show_tokens {
            let tokens = if self.has_usage {
                format!("  Tokens · {}", self.tally)
            } else {
                "  Token usage not reported yet".to_owned()
            };
            lines.extend(
                fold(&Line::of(tokens, Style::DIM), width)
                    .into_iter()
                    .take(most),
            );
        }

        // It is over the composer, which so stays where it is.
        if self.questions.is_empty() {
            if let Some(search) = &self.search {
                lines.extend(search.lines(&self.asked, most.min(8)));
            } else if let Some(finder) = &self.finder {
                lines.extend(finder.lines(self.session.as_deref(), most.min(8)));
            } else if let Some(menu) = &self.menu {
                lines.extend(menu.lines(most));
            }
        }

        let rule = Line::of("─".repeat(width), Style::DIM);
        let question = self.questions.front();

        lines.push(rule.clone());

        if let Some(question) = question {
            for line in clean(&question.text).lines() {
                lines.extend(fold(&Line::of(line, ASKING), width));
            }
        }

        let sure = question.is_some_and(|question| matches!(question.asks, Asks::Sure(..)));
        let secret = question.is_some_and(|question| question.secret);

        let written = match question {
            Some(_) => &self.reply,
            None => match (&self.search, &self.finder) {
                (Some(search), _) => &search.query,
                (None, Some(finder)) => &finder.query,
                (None, None) => &self.composer,
            },
        };

        let (rows, (row, column)) = written.rows(width.saturating_sub(2));
        let first = (row + 1).saturating_sub(most);
        let cursor = (lines.len() + row - first, column + 2);

        for (index, row) in rows.iter().enumerate().skip(first).take(most) {
            let mark = if index == 0 { "> " } else { "  " };

            let row = match secret {
                true => "•".repeat(crate::text::width(row)),
                false => row.clone(),
            };

            lines.push(Line::of(mark, ACCENT).with(row, Style::PLAIN));
        }

        if written.is_empty() && question.is_none() && self.search.is_none() {
            let about = match self.run {
                _ if self.finder.is_some() => "write what you remember of the session",
                Some(_) => "tell it something more",
                None => "ask for something, or / for the commands",
            };

            if let Some(line) = lines.last_mut() {
                line.push(about, Style::DIM);
            }
        }

        lines.push(rule);
        lines.push(Line::of(format!("  {}", self.status(sure)), Style::DIM));

        (lines, cursor)
    }

    /// The last line, which says what the keys do now or, when there is
    /// nothing to say of them, what the session uses.
    fn status(&self, sure: bool) -> String {
        if sure {
            return "y to go on, n or esc to leave it".to_string();
        }

        if !self.questions.is_empty() {
            return "enter to answer, esc to leave it without an answer".to_string();
        }

        if self.search.is_some() {
            return "History · ↑↓ select · enter edit · esc cancel".to_string();
        }

        if let Some(finder) = &self.finder {
            return finder.status();
        }

        if let Some(menu) = &self.menu
            && !menu.file
            && menu.at == 1
            && let Some(entry) = menu.chosen()
            && let Some(command) = self.commands.find(&entry.value)
        {
            let source = match &command.source {
                Source::Own(_) => "tui",
                Source::Host => "host",
                Source::Provider => "provider",
                Source::Extension(name) => name,
            };
            return clean(&format!(
                "{source} · {} · tab complete · esc close",
                command.usage()
            ))
            .replace('\n', " ");
        }

        if self.warned {
            return "ctrl+c again to leave".to_string();
        }

        if let Some(hint) = &self.hint {
            return clean(hint).replace('\n', " ");
        }

        let model = match self.model.as_str() {
            "" => "no model",
            model => model,
        };

        let mut status = format!("{}/{model}", self.provider);

        if let Some(context) = self.tally.context() {
            status.push_str(&format!(" · {context}"));
        }

        let detail = self.conversation.written.detail;
        let tools = format!(" · ctrl+o tools: {}", detail.label());
        if crate::text::width(&status) + crate::text::width(&tools) + 2 <= self.screen.width() {
            status.push_str(&tools);
        }

        status
    }

    /// Gives the terminal back, saying how to go on with the session.
    fn leave(&mut self) -> Result<(), Error> {
        let how = self
            .session
            .as_ref()
            .map(|session| Line::of(format!("go on with: rumbo -s {session}"), Style::DIM));

        self.screen.leave(how.as_slice())?;

        Ok(())
    }
}

/// Reads what the host answered, taking what it does not have as not said.
fn read<T: DeserializeOwned + Default>(answer: Value) -> T {
    serde_json::from_value(answer).unwrap_or_default()
}
