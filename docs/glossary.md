# Glossary

**Conversation.** The messages a model is asked to answer: what the user
asked and said, what the model answered, and what its tool calls returned.

**Message.** One turn of a conversation, the user's or the model's. Tool
results and what the harness tells the model are in the user's turn.

**Block.** One piece of a message: text, a tool call, a tool result, or
something whoever answered needs back as it was, which the loop carries
without reading.

**Run.** The work from the moment the model is asked to answer a
conversation until it stops calling tools, or the run fails or is
cancelled.

**Turn.** One request to the model and its answer. A run is one or more
turns.

**Model.** What answers a conversation with its next message. The core
knows it only as that.

**Provider.** A program that turns a conversation into the model's next
message. The host starts it as a process and speaks the Agent Provider
Protocol with it. It is the only part that knows a model API, and the one
that keeps the credentials for it.

**anthropic, openai, chatgpt.** The providers rumbo comes with: the one of
the Claude API, the one of OpenAI's API and of the servers that speak it, and
the one of the plan a person has with ChatGPT.

**Credential.** What proves to a server who asks, such as a key or a sign-in.
It belongs to the provider or extension that reaches that server, not to
the host. It comes from the environment or from signing in.

**Sign-in.** What a person gives rumbo by agreeing in their browser, instead
of a key, to use an account of theirs. It expires, and is renewed while the
server lets it.

**Function of a provider.** Something a provider can be asked besides a
message, such as listing its models or signing in. It describes its
functions, and the host passes a call and its answer on without reading
them.

**Dialog.** How a function of a provider or of an extension talks with the
person while it works: what it says, and what it asks. A tool can do the
same.

**Pool.** The processes of one provider, started as the requests that run
at once need them.

**Option.** A value a provider accepts with a request, beyond the model,
such as how thorough the model is. The provider describes its options, and
the host sends the chosen values without knowing what they mean.

**Usage.** The tokens of one request, as the provider counted them: those
it read from its cache, those it wrote there, the rest of what was sent,
and those of the answer. When the model is asked several times for one
request, it is the sum, and the conversation takes less.

**Thought.** What the model thinks on the way to its answer, or what the
service does for it meanwhile, such as a search of the web, when the
provider tells it. It is shown while it happens, and is no part of the
conversation.

**Context window.** How many tokens the model's context holds, when the
provider says.

**Transient failure.** A failure of a request that can succeed unchanged
later, such as a rate limit or a provider process that died. The request
is sent again after a pause, a few times.

**Overflow.** A request that did not fit in the model's context.

**Listener.** What is told the reports of the provider layer: what each
request cost, what the model thinks, and the requests that are sent again.

**Diagnostic.** A line for the person that no model wrote: what a provider
or an extension writes to its stderr, or a notice of the loop. A front end is told it as a
log.

**Session.** One conversation and the record of the runs that made it,
kept on the disk. It belongs to the directory it was started in.

**Entry.** One record of a session's history: something added to the
conversation, the system prompt in force, or a note. Entries are only ever
appended.

**Note.** An entry that is not part of the conversation: how a run ended,
or that a request was sent again. The model is never sent it.

**Resume.** To continue a session's last run where it stopped, when it
failed, was cancelled, or its process died. The model is told that it was
interrupted, and goes on with the same objective.

**Branch.** A new session that starts with a copy of what another holds,
as it is or as it was before something the person asked. The other is left
as it is.

**Compaction.** To replace everything the model saw with a summary of it,
which the model itself writes, when the context is nearly full or the
person asks. The session keeps it as an entry, and all that was before it.

**Cache miss.** A request that read less from the provider's cache than
the ones before it had left there, so the same tokens were paid for again.

**Ambient context.** What the model is told without asking: where it
works, the person's instructions, the skills there are, and what the
extensions add. Each of these is a section, sent when it changed.

**Instructions.** What a person always wants done their way, written in an
`AGENTS.md`, or else a `CLAUDE.md`: one of their own, in rumbo's directory,
for every session, and one in the session's directory.

**Skill.** What a person wrote down about one kind of task: a directory
with a `SKILL.md` that says what it is for. The model is told only that,
and reads the rest when a task needs it. It comes with a plugin, is the
user's own, or is the project's, in `.agents/skills`.

**History.** What a session holds, told as its runs told it while they
worked.

**Front end.** The program a person uses: it sends objectives and shows
what the agent does. The host speaks the Agent Frontend Protocol with it.

**tui.** The front end rumbo comes with for a person at a terminal: the
conversation, a composer, and commands.

**plain.** The front end rumbo comes with for pipes and scripts: the
model's text on stdout, and what happens meanwhile on stderr.

**Composer.** Where a person writes in a front end.

**Command.** A line starting with a slash that the front end handles itself
or sends to a function of the host, provider, or an extension instead of
giving the model a task.

**Host.** The process that runs the loop for a front end, and owns the
session, the tools, and the providers. It shows nothing itself.

**Harness.** rumbo itself: the loop at work in a session, with a provider,
for a front end. It is what the host of a front end is.

**Extension.** A program that gives the model tools besides rumbo's own,
tells it things when a run starts, or gives the person functions. The host
starts it as a process and speaks the Agent Extension Protocol with it.

**MCP.** The Model Context Protocol, which lets a server offer tools to a
client. The MCP adapter is that client to the server and an extension to
rumbo. Each registered server has its own extension name.

**Function of an extension.** Something a person can ask of an extension,
which the model is not told of. A front end offers it as a command named
after the extension.

**Replace.** To have a tool of an extension take the place of the tool of
rumbo's of the same name. The person says so; an extension cannot by
itself. It can still call the one it replaced.

**Program.** A provider, a front end, or an extension, as something rumbo
starts: a command, and the configuration it is started with. It is one the user
registered, one a plugin brings, or one rumbo comes with.

**Configuration.** The values chosen for a program, which it is given when
it starts. Their meaning is the program's own. For a provider, those it
describes as options are also the values its requests take when nothing
else is chosen.

**Setting.** A value chosen for rumbo itself, such as the provider a new
session starts with.

**Plugin.** A directory that brings programs rumbo has kinds of, named in
its manifest, and skills, all at once. What it brings is there without being
registered, and what the user chooses for it goes over what it comes with.
See [plugins.md](plugins.md).

**Objective.** What a person asks a run for, in their words, with the paths
of the files they gave with it.

**Function of the host.** Something a person can ask of the host itself,
whatever the provider, such as changing the model of the session. The host
describes its functions as a provider describes its own, so a front end
offers them without knowing them beforehand.

**Tool.** One capability offered to the model, declared by a name, a
description, and the schema of its arguments.

**Tool call.** A request of the model to run a tool, with arguments. Every
call gets a result, which says whether it failed.

**Steer.** What the user says to a run while it works. It reaches the
model before the next request, as the user's words. A steer that comes as
the model finishes keeps the run going.

**Inbox.** Where the steers wait until the loop looks.

**Observer.** What is told the events of a run.

**Event.** One thing that happened in a run: a piece of text the model
wrote, a message it finished, a call that started or got its result, a
steer, something the harness told the model, or a notice.

**Notice.** What the user should know that the model did not say:
something the loop did on its own.

**Cut.** An answer that ended at the limit on its length instead of where
the model would have ended it. The model is asked to continue, and the tool
calls in it are not run, since any of them may be incomplete.

**Interrupted call.** A tool call that never got a result, because the run
was cancelled or its process died. It is closed with a result that says so
when the conversation goes on.

**Working directory.** The directory the tools work in: where a relative
path starts and where commands run.

**Background command.** A command the model starts without waiting for it
to end, such as a server. It outlives the call and the run, writes its
output to a file, and is stopped with the tools.
