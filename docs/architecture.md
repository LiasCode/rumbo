# Architecture

rumbo is a loop around a model, and the things the loop depends on. It is
built in layers, each a crate of its own, so what a layer may know of the
others is what its dependencies say: a layer depends on the ones under it,
and never the other way.

There are six layers: the core, which is the loop and the tools; on it the
providers, which are how the loop reaches a model; on both, beside each
other, the front ends, which are how a person reaches the loop, the
sessions, which are how a conversation is kept, and the extensions, which
are how the loop is given more tools; on all of them the agent,
which puts them together and is the harness; and on the agent the program
a person starts, which gives the harness what they chose for it. Beside
them are the providers, extensions, and front ends rumbo comes with, which
know none of them.

## The core

The core (`crates/core`) is the loop and the tools. It knows a conversation,
something that answers it, and tools the answers may call. It does not know
where a conversation is kept, which model answers or how it is reached, what
an answer costs, or who follows the work. Each of those reaches the loop as
a trait a layer above implements, or as plain data it is given.

**Conversation** (`conversation.rs`, `message.rs`). The messages a model is
asked to answer, and the only thing the loop works on. It is plain data its
caller owns: the caller says what the user asks, the loop adds what happens
after, and the caller has all of it however the run ends. It keeps itself in
the form every model API takes, so the loop cannot send one that would be
rejected.

**Agent loop** (`agent_loop.rs`). Asks the model to answer the conversation, runs
the tool calls in the answer, and repeats until the model stops calling
tools. Before each request it adds what the user said to the run meanwhile,
from its `Inbox`. Around that it continues answers cut by the limit on their
length, and stops at once when it is cancelled. Before a request that may
not fit in the model's context, and after one that did not, it lets a
`Compactor` replace the conversation with a shorter one. It reports what
happens to an `Observer`, as events.

**Model** (`model.rs`). What answers a conversation with its next message.
It is all the loop knows of a model: a request goes in, with the system
prompt, the messages, and the tools, and a message comes out, with why it
ended. Choosing a model, reaching it, retrying a request that failed for a
passing reason, and counting what it cost belong to whoever implements the
trait.

**Tools** (`tool.rs`, `tools/`). What the model can do: read, write, and
edit files, and run commands. The set is small because every declared tool
costs tokens on every request, and a shell already reaches everything else.
A result is text, and can show images with it. `read` reads every file the
same way, as text, whatever kind it is. While it works, a tool can tell the
person how it goes and ask them something, through an `Asker` the loop is
given. The tools keep a little state: a record of the files the model
has seen, so it cannot replace a file whole without knowing what is in it,
the processes left running in the background, and the files the tools save
for the model. All of it goes when the tools do.

## The providers

The provider layer (`crates/provider`) is the only way to reach a model. A
provider is a program that turns a conversation into the model's next
message; the host starts it as a process of its own and speaks the Agent
Provider Protocol with it, which [protocol.md](protocol.md) specifies. That
boundary is what lets users bring their own: a provider can be written in
any language, and the ones that come with rumbo cross the same
protocol and get no shortcut. Credentials belong to the provider, which
keeps them where it chooses; the host keeps none.

**Provider** (`provider.rs`). What a provider is to the host: it is asked
for one message, with the model, the conversation, and the options chosen,
and answers with the message, what the request cost, and how large the
model's context is. A failure says whether sending the request again can
help.

**Process and pool** (`process.rs`, `connection.rs`, `pool.rs`). A provider
process, and as many of them as the requests that run at once need. A
process answers one request at a time; any of them can answer any request,
since every request carries the whole conversation, so one that died is
replaced by the next request. What a provider writes to its stderr is its
diagnostics, which are passed on for the person. A provider can be asked for
functions of its own, too, such as signing in, and one of them can talk with
the person while it works, through a `Dialog` whoever called it gives.

**The loop's model** (`model.rs`). A provider with what was chosen for it,
the model, the options, and the limit on an answer, is what the loop asks
for each message. A request that failed for a passing reason is sent again
here, after a pause, a few times. What the loop does not know of a request,
what it cost, what the model thought on the way, and that it was sent again,
is reported to a `Listener`, as the loop reports to its `Observer`.

## The front ends

The front end layer (`crates/frontend`) is how a person reaches the loop. A
front end is the program a person uses: it sends objectives and shows what
the agent does. The host speaks the Agent Frontend Protocol with it, which
[frontend-protocol.md](frontend-protocol.md) specifies, over whatever
carries the lines. As with providers, that boundary is what lets users
bring their own, in any language, and the ones that will come with rumbo
cross the same protocol. The layer knows how to talk with a front end, and
nothing of what a run does.

**Connection** (`connection.rs`). The host's end of the protocol with one
front end. The host speaks first, and says what the front end is attached
to; from then on the front end asks, and is answered in the order it asked,
but for what takes long, a run or what a provider has to be asked for, which
is left working while the next request is read. A host has one run at a time.
When the front end closes the connection, the run in progress is cancelled
and waited for, and the host's work for that front end is over.

**Dialog** (`dialog.rs`). What a function of a provider says to the person
and asks them while it works, as a sign-in does. The host carries both
without reading them, and records neither the questions nor the answers.

**Run** (`run.rs`). One run a front end asked for, while it works. It is
what the loop reports to and hears from: the loop's `Observer`, its `Inbox`,
and its `Asker`, and the provider layer's `Listener`. What they tell it becomes
events that name the run. What the front end tells the run waits there
until the loop takes it, and is answered once the model was told, so a
front end knows whether its words arrived. What the host has to say of a
session besides, such as that its conversation was summarized, goes through
a `Teller` (`teller.rs`), in a run or out of one.

**Host** (`host.rs`). What the layer needs from what is built on it: the
work of a run, what the provider offers, and the functions of the host,
which are what a person can ask of the host itself, whatever the provider.
A program puts the loop and a provider behind it.

**Process** (`process.rs`, `os/`). A front end the host starts itself. It
keeps the terminal the host was started in, to draw on it and read its
keys, so the protocol goes apart from it, on two streams the program is
given besides its three. A front end that starts the host needs none of
this: the protocol is then on the host's stdin and stdout.

## The sessions

The session layer (`crates/session`) is how a conversation is kept. A
session is one conversation and the record of the runs that made it:
entries that are only ever appended, in files a person can read, in the
form rumbo has always written them, so the sessions of the version written
in Go go on here. The layer knows nothing of front ends: what it tells of
a session, whoever shows it turns into what it shows.

**Store** (`store.rs`, `session.rs`). The sessions on the disk. Each is a
directory of its own under the user's data: what the session is, and its
entries, one to a line. A process opens a session for itself alone, and
only then appends to it; each entry is on the disk before anything depends
on it. What the session is, its title and what it uses, can change; its
entries cannot. A branch is a new session that starts with a copy of the
entries of another, so going back to an earlier point never takes anything
from the session it happened in.

**Entries and transcript** (`entry.rs`, `transcript.rs`). What an entry
records, and what the entries of a session add up to: the conversation a
model is sent, what the last run was asked, and whether it finished. This
is the single place that turns a session into a conversation.

**Recorder** (`recorder.rs`). Keeps a run in its session as it happens. It
is one more `Observer` of the loop and `Listener` of the provider layer:
each thing they report that is added to the conversation becomes an entry,
with what the answer cost and who gave it. The loop does not know it is
kept.

**History** (`history.rs`). Tells what a session holds as its runs told it
while they worked, so a session that is opened again can be shown as if
every run had been followed. What a person asked in the sessions of a
directory is told too, so it can be brought back to them; and what a
session cost, how its last run ended, and where a branch of it can start
(`summary.rs`).

## The extensions

The extension layer (`crates/extension`) is how rumbo is given what it does
not have. An extension is a program that gives the model tools of its own,
beside rumbo's or in place of one of them, tells it things when a run
starts, offers the person functions, and is told what the runs do, each
only when it declares so. The host speaks the Agent Extension Protocol with
it, which [extension-protocol.md](extension-protocol.md) specifies. rumbo
stays small because of this boundary: what only some people need is an
extension, in any language, and costs nothing to the rest.

**Extensions** (`extensions.rs`, `process.rs`, `connection.rs`). The
extensions of a harness, a process each. A process is started when a run
first needs it and kept from one run to the next, so what it holds lasts;
it is started again when it died, when what it is started with changed, or
when it says that what it declares did. It answers several requests at
once, and while it answers a call of the model it can talk with the person
who follows the run and use rumbo's own tools (`host.rs`).

**Offers** (`offers.rs`, `tool.rs`, `picture.rs`). What the extensions give
one run: their tools, as tools of the loop, and their sections of the
ambient context. What a model could not be given, a name taken or a
declaration its API would refuse, is refused here, before the run starts.
What a call returns is bounded as a tool of rumbo's is, and its images are
made such that every model API reads them.

## The agent

The agent layer (`crates/agent`) is the harness: the layers put together.
It is the host of one front end, and runs the loop in a session, with a
provider, for whoever is at the other end of the connection. Each layer
under it knows its own part; this is the only one that knows they are
parts of one thing. To what a run does it adds two things: what the model
is told without asking, and the summary of a conversation that got long.

**Harness** (`harness.rs`). What the host does for its front end. A run
starts from what the session's entries add up to, with what it was asked
added to them, or with the note that it goes on; the loop works on that with
the provider, the tools, and what the extensions give it; and the run's
ending is left in the session. It answers what the session holds, what was
asked in its directory, and what the provider offers. A harness is given what the user chose
(`configuration.rs`), with the providers there are as things that answer and
can be described, by name (`source.rs`), so it does not know that a provider
is a process, nor where anything chosen is kept. It asks each time, so what
is changed applies to the run after it. The options a request takes are laid
one over another (`options.rs`): those the provider's configuration sets,
then those chosen for the session, then those a run chooses for itself.

**Ambient context** (`ambient.rs`, `skills.rs`). What the model is told
before what it is asked: where it works, the person's standing
instructions, and the skills there are. It is little, since it is paid for
on every request and the model finds out the rest with its tools. It is
recorded in the session as any other thing the model is told, and a run
adds only the sections that changed since, so a project that stays as it is
costs nothing more.

**Compaction** (`compaction.rs`). What keeps a conversation within the
model's context: the loop's `Compactor`. When the context is nearly full
the model is asked to summarize the conversation, through the same request
as any other, and the summary takes its place, as an entry of the session.
A person can ask for it, too.

**Functions** (`functions.rs`). What a person can ask of the harness itself,
whatever the provider: how the session stands, to give it a title or make a
branch of it, and to change its provider, its model, and its options. What
is chosen is the session's, which keeps it, and applies to the runs that
start after it: a run in progress ends with what it started with, also when
its provider is not the session's any more. What is set for every session is
shown and changed here, too.

**Setup** (`setup.rs`, `providers.rs`, `extensions.rs`). What is set for the
providers and the extensions, shown and changed. Only a provider knows its
settings, so it is started to say them, and a change is tried on it, or on
the extension, before it is kept. It needs no session and no front end: the
functions of the harness and the commands of the program are two ways to the
same thing, and check and say the same.

**Requests** (`request.rs`). What a provider was sent for a turn of a stored
session, rebuilt from its entries with the code that sends requests. It is
how a person sees what the model saw, and the proof that an entry is not
missing.

**Processes** (`processes.rs`). What the harness and the programs it
started use of the machine, for a front end that shows several sessions to
say what each costs.

**Followers** (`followers.rs`, `told.rs`). The loop reports to one
observer, and a run has two that follow it: the recorder of its session
and the run of the front end. They are told through one, the recorder
first, so what a person is shown is already kept. The other way, what a
session tells of its past is put in the words the front end protocol has
for it, since neither of the two layers knows the other.

## The program

The program (`crates/cli`) is `rumbo`, what a person starts. It is the only
part that reads what the user chose and the command line; from them it
works out what one start uses, and hands it to the harness. Everything
under it is given what it needs, and reads nothing by itself.

The evaluation runner (`evals`) is a separate development tool, not a
part of the harness. It uses the program's configuration reader to select
one provider, starts a binary in a fresh copy of each task, and measures
its work through the session layer. The same checks can therefore compare
different builds without changing a user's sessions. This isolates context,
not the filesystem or the account used to reach a model.

**Command line** (`args.rs`). What rumbo is asked to do: start a front end
and be its host, or be the host of the front end that started it, in a new
session or one that is continued; be a provider or an extension it comes
with; or one of the commands below.

**Binary updates** (`update.rs`). The program embeds the same installers
used for a first install (`install.sh`, `install.ps1`). They verify the
native archive against the published release checksums before replacing
the executable. Updates are independent of sessions and configuration;
other installation paths are left to their package managers.

**Sessions** (`sessions.rs`). The stored sessions, listed for a person or
for a front end, renamed, and deleted; and what one holds, its entries and
the requests they came from. A harness is one session and does nothing with
the others, so this is the program's.

**Commands** (`commands.rs`, `frontends.rs`). What is chosen, shown and
changed from a terminal, with no session: rumbo's own settings, and the
providers, the front ends, and the extensions. The harness does it for the
providers and the extensions. A front end needs the terminal to start, so it
is the one whose changes are kept without being tried.

**What the user chose** (`home.rs`, `config.rs`, `system.rs`, `chosen.rs`).
One file, in rumbo's one directory, that holds what somebody set and nothing
else. It is the file the rumbo written in Go keeps, so both read it the same
way. It is read again whenever something in it is needed. A key rumbo does
not know is refused, so that a misspelled one is not ignored.

**Changing it** (`edit.rs`). The file is the user's, who writes in it by
hand, so rumbo changes only the values of its text it is asked to and leaves
the rest, comments included, as it was. What comes out is read again before it is kept: if it
does not say exactly what was meant, the file is left alone and the person
is told.

**Programs and plugins** (`programs.rs`, `plugins.rs`). A provider, a front
end, and an extension are programs rumbo starts, found by name: the one the
user registered with its command, or the one that rumbo or a plugin brings,
with what the user chose for it over what it comes with. A plugin is a directory whose manifest
says the programs it brings; it can bring skills, too.

**Adding a plugin** (`installer.rs`). A plugin is added, or brought up to
date, only when it fits beside what there is, its programs are built, and
they start; otherwise everything is left as it was. So what a plugin brings
works when it is there, and what it is told to replace is the user's word
and not the plugin's. [plugins.md](plugins.md) says what a plugin is for
whoever writes one.

**Start** (`start.rs`). What a start uses: the session it
continues, its provider with the model and the options chosen, and the
front end. What is wrong with any of them is said here, before anything
starts.

**Host** (`host.rs`, `signals.rs`). Starts the front end, or runs one of
those that are part of the program; gives the harness its ends of the protocol
and its provider; and ends as the front end does. For the terminal UI it
starts a host for each session the person goes to. The terminal's interrupt
does not end it, since the front end decides what that key means; when the
system asks it to end, the run in progress is cancelled and recorded as
such.

## The providers rumbo comes with

There are three (`crates/providers`): anthropic, for the Claude API; openai,
for OpenAI's API and for the many servers, local and hosted, that speak it;
and chatgpt, for the plan a person has with ChatGPT. The second speaks either
of the two APIs OpenAI has, since most servers have only the older one, and
OpenAI's reasoning models need the newer one to use tools. The third speaks
the newer one, under the conditions of the plans. What they do the same way,
reaching a server, telling a failure that may pass from one that will not,
and the key of a server, is written once.

They are providers like one anybody writes. The host starts each as a
process of its own, which is the `rumbo` program asked to be that provider,
so there is nothing else to install. They depend on no layer: what they share
of the protocol, the provider's end of the connection and what travels over
it, is a crate of its own (`crates/serve`), as the front end's end is.

## The MCP adapter

`rumbo extend mcp` (`crates/extensions`) makes one MCP server an extension.
The host speaks only the Agent Extension Protocol to it, through the same
program-side machinery as the providers (`crates/serve`). The adapter owns
the server process or HTTP session. It translates the tools the person
chose and maps their names back on each call. If the server requires a
sign-in, the adapter can offer that function before it has any tools. A
change in sign-in tells the host to get fresh declarations for the next run.

## Reaching servers

Providers and the MCP adapter share HTTP and event streams (`crates/http`),
not the APIs they speak over them.

**Credentials** (`crates/credentials`). A key is in the environment, or is
given once by the person, through the provider's function to sign in, and kept
in a file of rumbo's directory that only the user can read. It is kept by the
address of its server, so a key never goes to another server than the one it
was given for. It is the file the rumbo written in Go keeps, so a sign-in of
one is the other's too. Providers and the MCP adapter use this crate; the
host does not read it.

**Signing in** (`crates/signin`). A server
with accounts gives no key: the person agrees in their browser, which comes
back to an address where the program waits on their own machine, or whose
address they paste when the browser runs on another. What that gives expires
and is renewed with a token that works once. So only one process renews it at
a time, under the lock of the file it is kept in, the others take what that
one got, and a renewal that began is finished even if who asked for it is
cancelled. ChatGPT checks a signed proof of identity. For MCP, the server
directs the adapter to the authorization service that issues its tokens.

## The front ends rumbo comes with

There are two, and a start uses the one that fits where it is: the one for
a person at a terminal, and the one for pipes and scripts without one.

tui (`crates/tui`) is for a person: the conversation as it happens, a
composer to write in, and what the host, the provider, and the extensions
offer, as commands. It takes the whole terminal while it is there, with the
composer always in its place at the bottom and the conversation scrolling
over it, and leaves what the person had there as it was. So it keeps the
conversation as it was written, and folds it to fit the terminal each time
its size changes. The TUI handles `/help`, `/continue`, `/new`, and
`/sessions` itself. It builds the rest of the command list from the
functions the host, provider, and extensions describe, so adding a function
needs no change to the TUI.

It shows one session at a time, and keeps no other open. A host is one
session, so going to another, a stored one, a new one, or a branch just
made, is to connect to another host and close the connection to the one of
before, which ends it. The new one opens first, so one that cannot be
opened leaves the person where they were. The host knows nothing of the
other sessions: the program gives the TUI the way to list them and to open
one (`sessions.rs`).

plain (`crates/plain`) is for pipes and scripts: the model's text goes to
stdout and what happens meanwhile to stderr, with no control of the
terminal. It works on what was asked on the command line or piped in and
ends with it; with a person at the terminal and nothing asked, it asks for
one objective after another. An interrupt cancels the run in progress,
through the protocol.

They are front ends like one anybody writes: they depend on no layer, and
all they know of a host is the protocol. What the program gives the TUI
besides, any other has with `rumbo sessions -json` and `rumbo serve -s`.
What they share of the protocol, the front end's end of the connection and
what travels over it, is a crate of its own (`crates/client`), which holds
only what they use. The program has them built in, and runs them in its own
process, where the two speak the protocol over a stream that never leaves
it; so rumbo works from a terminal with nothing else added, and on every
system the same way.

## The framing of the protocols

The three protocols are JSON-RPC 2.0 messages, one to a line. That framing is a
crate of its own (`crates/jsonrpc`), which knows no layer, and what the
messages say is each protocol's own.

## The files rumbo keeps

A file that is read to be written back, as what a session is, what the
user chose, and the credentials are, is changed while its directory is held, and replaced in one
step. That is a crate of its own (`crates/files`), which knows no layer, so
every file is changed by the same rule: two processes do not lose each
other's change, and nobody reads half of one. The rumbo written in Go holds
the same directories.

## The operating system

What differs between Linux, macOS, and Windows is kept in three places, each
with a file per system, so the rest of the code is the same on all of them:
how a program is started in a group of its own and that group stopped
(`crates/procgroup`), which every layer that starts programs uses, and
which starts those that are spoken to over their stdin and stdout; the shell
the shell tool runs, bash on Unix and PowerShell on Windows
(`crates/core/src/tools/os`); and how a front end the host starts is given
its ends of the protocol, as the file descriptors 3 and 4 on Unix and as two
handles it inherits on Windows, which passes a program no descriptor past
its three (`crates/frontend/src/os`).

Other differences are local to the modules that need them: which file a
process locks to have a session for itself, the entries themselves on Unix
and a file beside them on Windows, where a locked file cannot be read by
anyone else, nor a directory renamed while it is open
(`crates/session/src/os.rs`); how a directory is held, with a
file in it on Windows, which cannot lock one (`crates/files/src/lib.rs`);
how the system asks the program to end (`crates/cli/src/signals.rs`);
what opens an address in the person's browser, where there is one
(`crates/cli/src/browser.rs`); and which installer runs for a binary update
(`crates/cli/src/update.rs`).
What the processes of the harness use is asked of `ps`, which Windows does
not have, so there the harness says that it cannot tell
(`crates/agent/src/processes.rs`).

HTTPS connections use the system's own encryption library
on macOS and Windows. Linux has no such one, so there it is a library built
with rumbo (`crates/http/Cargo.toml`), part of which is in C: building or
checking rumbo for Linux takes a C compiler for Linux, from any system.

## Rules the design depends on

**A layer knows only the layers under it.** The core knows no other layer,
the providers know only the core, and the front ends, the sessions, and the
extensions each know those two and not each other; the agent knows them all, and the
program is on top. What a layer above needs from the loop it gets through
the traits the core defines, and what it needs the loop to know it puts in
the conversation.

**The request is the conversation and nothing else.** The loop sends the
system prompt, the messages, and the tool declarations as they are, and
adds nothing on the way. The provider layer adds only what was chosen for
the provider, the model, its options, and the limit on the answer, and
sends the rest as it got it: the arguments of a tool call go back to a
provider as it wrote them, to the byte. Anything that should influence the
model must be in the conversation first.

**Each request extends the one before.** The system prompt is constant, the
tools are declared in an order that does not change, and the conversation
only grows at its end. That is what lets whoever answers keep the start of
a request from one to the next. A compaction is the one exception: the
conversation starts over from the summary, and grows from there. When a
provider reads less from its cache than it should have, the person is told.

**Everything added to the conversation is reported.** Each message of the
model, each result of a tool, and each thing the user or the harness told
the model is an event when it is added. A layer that keeps conversations
can therefore keep one as it happens, without the loop knowing that it is
kept.

**The conversation is always one a model can be sent.** Roles alternate,
and a tool call left without a result, by a cancel or by the death of the
process, is closed with one that says so before anything else is said.
Continuing a run that was stopped needs nothing more than running again.

**The model decides when the work is done.** A run ends when the model
stops calling tools. The harness does not judge the result; checking the
work is part of the task.

**Tool output is bounded.** A result stays in the conversation and is paid
for on every later request, so results are kept small: a file is read in
windows, and long command output is reduced to its beginning and end, with
the whole of it saved to a file the model can search while the tools last.

**A cancel stops the work, not only the wait for it.** A request that is
cancelled is dropped, which tells its provider to stop, and a command that
is cancelled, or that runs out of time, is stopped together with the
processes it started.

**A provider is reached only through the protocol.** The host starts it,
speaks the protocol on its stdin and stdout, and stops it; it does not know
which model API is behind it. A provider that stops answering is stopped,
and nothing the host starts outlives the host.

**An extension adds, and never in silence.** It reaches the model only
through its tools and its sections, which it declares when it starts; it
takes the place of a tool of rumbo's only where the person said so, and what
it is told of a run changes nothing in it. A run whose extensions do not all
start does not start either: one with some of its tools missing would not be
the one the person asked for. The tools of the extensions are declared after
rumbo's own, in an order that does not change.

**History is append-only.** Entries are never edited or deleted. What
changes what the model is sent, a new system prompt or a summary that
replaces the conversation, is a new entry.

**The conversation is rebuilt from the entries and nothing else.** A run
starts from what its session's entries add up to, and what the loop adds
is recorded as it reports it, so the entries of a session always add up to
the conversation its last run ended with, and a session reproduces what
the model was sent at every turn.

**Every run leaves its ending in the session.** A run closes with a note:
done, failed, or cancelled. A run without one was killed. That is what
makes continuing it possible, and why a failure is never only on the
screen.

**A harness is one session.** It starts in a new session, which its first
run makes, or continues one, works in it one run at a time, and ends with
it: it does not list the others or move to another. So each session has
its own provider processes and its own tools, and what goes wrong in one
stays there. A front end that shows several sessions starts a harness for
each.

**What the user chose is read in one place.** Only the program reads the
configuration file, the environment, and the command line. The person's
instructions and skills are no configuration: the harness reads them for
the model, in the directories the program gives it. Each layer
under it is given what it needs, so none of them behaves differently for
something it found by itself. What cannot be what was meant, a key nobody
knows or an option the provider does not have, stops rumbo before a front
end starts, instead of being guessed.

**A session is one process's at a time.** A process holds a lock on a
session while it works in it, which the system drops when the process
dies, however it dies. Two processes cannot interleave entries into a
history that neither of them sent.

**A front end is reached only through the protocol.** Everything a person
should see is an event or an answer: no layer writes to the terminal, which
is the front end's own. What reports a run never waits for the front end to
read, and a front end that is gone ends its run instead of holding it.

**A person's words are answered when the model was told.** What a front
end tells a run is answered once it is in the conversation, and fails when
the run ended first, so no word is lost without the person knowing.

**It runs on Linux, macOS, and Windows.** Code that depends on the system
lives only where the architecture says it does, and everything else uses
what is the same on all three. Every check builds the code for each of
them. Only Linux is used and tried by hand; macOS and Windows are checked
by continuous integration alone, so what a test cannot show there has not
been seen to work.
