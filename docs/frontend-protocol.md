# Agent Frontend Protocol

Version 3. In version 1 a host worked in several sessions of a project: a
`run` and a `history` could name one, and the host had functions that
listed them and moved between them. A host is now one session, so those
are gone. In version 2 a person gave images with what they said, in an
`images` field of `run` and `steer`; they now give files of any kind, by
their paths, in `files`. A host and a front end that speak different
versions refuse each other in `initialize`.

The protocol connects a **front end** to the rumbo host. A front end is what a
person uses: it sends objectives and shows what the agent does. The host owns
the session, the tools, and the loop, and shows nothing itself.

The host's side of it is the `rumbo-frontend` crate
([crates/frontend](../crates/frontend)); the host is the harness, the
`rumbo-agent` crate ([crates/agent](../crates/agent)), and `rumbo` is the
program that starts it ([crates/cli](../crates/cli)). Together they do not
do yet all that this document says of the host. Of the front ends of its own
rumbo has `plain`, which a start uses when no other is chosen, and not
`tui`; `plain` is part of the program, so there is no `rumbo attach`. The
host does not say what its processes use, so `processes` is not found.
`invoke` calls only the host's own functions, and not a provider's, and the
host asks nothing with `ask`. It has no ambient context, no tool of its says
what it is doing, and it does not summarize a conversation, so it sends no
`context` and no `tool_progress` events, though a history tells the context
and the summaries a session already holds. The files given with a `steer`
reach the model, and a history tells them in the text of the steer, not in
its `files`. And of the [functions of the host](#functions-of-the-host) it
has those of the system but `processes`, those of the session but `skills`
and `compact`, and those of the providers, and none of the extensions.
`system-set` refuses `compact_at` and `computer`, which it does nothing with
yet, and `config` says so of them.

## Transport

Messages are JSON-RPC 2.0 objects, **one per line**, UTF-8. There are two
ways to be connected, with the same messages on both:

| Who starts whom | The front end reads from | The front end writes to |
|---|---|---|
| `rumbo` starts a registered front end | file descriptor 3 | file descriptor 4 |
| `rumbo` starts a registered front end, on Windows | the first handle `RUMBO_FRONTEND_HANDLES` names | the second |
| The front end starts `rumbo serve` | the host's stdout | the host's stdin |

Windows passes a program no file descriptor past stderr, so there the host
gives the front end two inherited handles instead, and names them in its
environment: `RUMBO_FRONTEND_HANDLES=<read>,<write>`, in decimal. Nothing
else changes, and on Linux and macOS the variable is not set.

A registered front end keeps stdin, stdout, and stderr connected to the
terminal, so it can draw and read keys freely. A front end that starts
`rumbo serve` passes it the same flags as `rumbo` (`-c`, `-r`, `-s`, `-p`,
`-m`, `-o`) and sets its working directory to the one the session works in.

Closing the connection ends the host: it cancels the run in progress, stops
the providers, and exits. SIGTERM and SIGHUP end it the same way, and close
the connection. The exit code of a registered front end becomes the exit
code of `rumbo`, unless a signal ended the host.

Requests are handled in the order they arrive. What reaches a provider is
answered when it is done, without holding up what comes after it: a `run`
is accepted in order and answered when it ends, and `describe`, the
provider's functions, and the host's functions that ask a provider,
`session-set`, `session-values`, `compact`, `provider-models`,
`provider-show`, `provider-set`, `provider-values`, and `provider-add`, are
answered when the provider has, and those that start the extensions,
`extension-show`, `extension-set`, and `extension-add`, when they have. A
`processes`, and the host's function of that name, are answered when the
system has said what they use. A `history`, a `recall`, and the host's
other functions are answered at once, before the request after it. A front
end that needs one of those to take effect before another request waits
for its answer.

## Sessions

A host is one session: the one `initialize` names, or a new one, which its
first run makes. Every run works in it, one at a time, and the host's
functions act on it. Its root is the directory the host was started in, or
the one the session it continues was, which `initialize` says as `dir`.

A front end that wants another session starts another `rumbo serve`: with
`-s` and an id to continue one, as the session a `branch` made, or with
neither for a new one. Each host is a process of its own, with its own
provider and extension processes, so a front end that shows several
sessions holds one connection to each, groups them as it likes, by their
`dir` for one, and closes those it no longer needs. Stored sessions are
listed, renamed, and deleted from the command line (`rumbo sessions`).

A front end learns the sessions there are from `rumbo sessions -json`,
which prints those of its working directory, or with `-all` those of
every one, as a JSON array, most recently used first:

```json
[{"session": "4cf0261c", "title": "fix the failing test", "dir": "/home/me/project",
  "used": "2026-11-24T10:02:11Z", "state": "done", "in_use": false, "turns": 6}]
```

`dir` is the session's root; `parent`, when there is one, the session a
branch came from; `state` how the last run ended: `new`, `done`, `failed`,
`cancelled`, or `interrupted`; and `in_use` whether a rumbo process holds
the session now. Fields may be added.

## Lifecycle

![The host sends initialize and the front end answers; the front end sends run, and the host sends many event notifications, then the result when the run ends; more runs follow, until the front end closes the connection.](frontend-lifecycle.svg)

## Methods

### `initialize` (request, host to front end)

The host speaks first.

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{
  "protocol": 3,
  "dir": "/home/me/project",
  "session": "4cf0261c",
  "title": "fix the failing test",
  "provider": "anthropic",
  "model": "claude-opus-5-5",
  "objective": "fix the failing test",
  "config": {}
}}
```

- `protocol` is 3.
- `dir` is the directory the session works in, which is its root.
- `session` is the host's session, absent when it is a new one; the first
  `run` carries its id in its events and its result. `title` is what the
  session is called, absent with it.
- `model` is empty when nothing chose one yet: a provider has no model set
  for it, and the command line gave none. A run is refused until one is
  chosen, with `use` or with the run's own `model`.
- `objective` is what the user already wrote on the command line, if anything.
  A front end is expected to run it without asking again.
- `resume` is `true` when the user asked to continue the session's unfinished
  run (`rumbo -r`). A front end is expected to send a `run` with `resume`.
- `config` is what the user chose for the front end (`rumbo frontend
  set`, or its `config` in rumbo's `config.yaml`), as JSON. Its meaning is
  the front end's own.
- `functions` are what the host itself can be asked, whatever the provider.
  See [Functions of the host](#functions-of-the-host).

Result: `{"protocol":3,"name":"my-frontend","config":{}}`.

`config` in the result is the start configuration in force: the one given,
with the front end's own default for every field it was not given. The host
stores none of it: only what the user chose is kept. Nor does it check what
the user chose, since a front end needs its terminal to start: a front end
refuses a field it does not have, or a value it cannot use, and says why,
as rumbo's own do.

### `run` (request, front end to host)

```json
{"jsonrpc":"2.0","id":1,"method":"run","params":{"objective":"add a --json flag"}}
```

Starts a run on `objective`. Instead of an objective, `{"resume": true}`
continues the session's last run where it stopped: one that failed, was
cancelled, or was cut short by the host dying. It is an error when the last
run finished.

`files` are what the person gave with the objective: a list of paths, each
of a file of any kind where the host runs, absolute or from the session's
directory. The host reads none of them: it tells the model each path after
the objective, and the model reads the file with its tools when it needs
to. A run of files alone, with no objective, is taken too. What has no
path, such as an image pasted from the clipboard, or a file from another
machine, the front end saves first, where and for as long as it chooses;
the host keeps the path, not the file, so a history names a file that may
be gone.

It runs in the host's session, which has one run at a time: a run sent
while another works, or while the session is being compacted, is refused
with a JSON-RPC error.

Two optional fields choose, for this run, among what the provider offers:
`model`, and `options`, an object of option values. What is left out keeps
the value in force in the session, which `describe` reports. A run in a
session without a model, and with none of its own, is refused.

The result arrives when the run is over, however it ends:

```json
{"status":"done","session":"4cf0261c"}
```

| `status` | Meaning |
|---|---|
| `done` | The model finished the task. |
| `failed` | The run ended with a problem; `error` explains it. |
| `cancelled` | The front end cancelled it. |

Other requests can be sent while a run works, without waiting for its
result; each answer carries the id of its request. A run is named by the id
of its `run` request in its events, in `cancel`, and in `steer`, so a front
end should not reuse the id of a run in progress.

### `describe` (request, front end to host)

```json
{"jsonrpc":"2.0","id":2,"method":"describe"}
```

Asks what the session's provider offers and what is in force there. It is how a front end shows a model picker or a settings form for a
provider it knows nothing about.

```json
{"provider": "anthropic",
 "model": "claude-opus-5-5",
 "options": {"effort": "high"},
 "offers": {
   "model": {"type": "string", "values": "models"},
   "options": [{"name": "effort", "type": "string", "enum": ["low", "medium", "high"]}],
   "functions": [{"name": "models", "description": "List the models this account can use"}]}}
```

- `model` and `options` are what a run uses unless it says otherwise: the session's model, and the values the provider's
  configuration gives its options, with those chosen in the session over
  them. `use` changes the model for the session, and `session-set` the
  options.
- `offers` is the provider's own description, passed on unchanged. Its format
  is specified in [the provider protocol](protocol.md#describing-the-provider).
  Any part of it may be absent.
- `extensions`, when there are any, are the extensions that offer functions:
  `[{"name": "notes", "functions": [...]}]`, each function described as a
  provider's is. A front end offers them as commands too; since two
  extensions can each have a function called the same, it names each
  command after its extension, as the terminal UI's `/notes-forget`.

The first `describe` starts the provider, so it can fail for the same reasons
a first run can. It starts the extensions too; when they do not all start,
a `log` event says why, and the answer has no `extensions`.

### `history` (request, front end to host)

```json
{"jsonrpc":"2.0","id":4,"method":"history"}
```

Asks what the host's session holds. The answer tells it in events, oldest
first, the same events its runs sent while they worked, so a front end can
show a session it continues as if it had followed every run:

```json
{"session": "4cf0261c",
 "events": [
   {"type":"objective","session":"4cf0261c","text":"fix the failing test"},
   {"type":"text","session":"4cf0261c","text":"Let me look"},
   {"type":"turn","session":"4cf0261c","usage":{"input":900,"output":40},"context":940},
   {"type":"ended","session":"4cf0261c","status":"done","took":12840}]}
```

The events name no run, since run ids belong to the connection that sent
them. Three types appear only here, for what a front end otherwise knows of
the runs it follows itself: `objective`, `steer`, and `ended`. Text comes
whole rather than in pieces, a tool call is told when its result is, and
one that never got a result is told as started. A new session holds
nothing yet: its `session` is absent and `events` is empty.

A history asked for before a `run` is answered before the run starts, so
none of the run's events are missing from it or told twice.

### `recall` (request, front end to host)

```json
{"jsonrpc":"2.0","id":5,"method":"recall","params":{}}
```

Asks what the person asked in the sessions started in the host's
directory, this one and the others, so a front end can bring it back to its
input. The answer holds the objectives and what was
said to runs while they worked, most recent first, each text once, up to
the last thousand:

```json
{"asked": ["and its tests", "fix the failing test"]}
```

It comes from the sessions themselves: what a deleted session held is gone
from it too, and the answers to a provider's questions, which are never
recorded, are never in it. A host without it answers that the method is
not found, and a front end goes on without.

### `processes` (request, front end to host)

```json
{"jsonrpc":"2.0","id":6,"method":"processes","params":{}}
```

Asks which processes the host has running and what each uses of the
machine now. A front end that holds several hosts, one for each session it
has open, asks each of them to say what they cost, and closes those it
does not need.

```json
{"processes":[
 {"pid":4120,"parent":4100,"role":"host","command":"rumbo","memory":25100288,"cpu":0.4},
 {"pid":4131,"parent":4120,"role":"provider","name":"openai","command":"rumbo","memory":19300352,"cpu":0.1},
 {"pid":4140,"parent":4120,"role":"extension","name":"mcp","command":"rumbo","memory":18874368,"cpu":0},
 {"pid":4152,"parent":4140,"role":"extension","name":"mcp","command":"node","memory":61865984,"cpu":1.2},
 {"pid":4203,"parent":4120,"role":"background","command":"python3","memory":11534336,"cpu":3}
]}
```

The host is first, and each of the others comes after the one that started
it, which `parent` names. `role` says what a process is to the host:

- `host`: the host itself.
- `frontend`: the front end, when the host started it. A front end that
  started the host is not the host's, and is not listed.
- `provider` and `extension`: a process of the provider or the extension
  `name` names, or one that process started, such as the server an
  extension runs.
- `background`: a process the model left running with `bash`, or one of
  its group.
- `command`: anything else the host has started, such as the command a
  tool is running.

A front end should not take a role it does not know for an error; more may
be added. `command` is the program's name, without its arguments, which may
hold what nobody should be shown.

`memory` is what the process holds in memory, in bytes, and `cpu` the
processor time it has used since it started, in seconds, both as the
system's `ps` reports them: memory two processes share is counted in each,
so their sum is the most they hold together, and the time is as fine as
`ps` writes it, which is whole seconds on Linux. A front end that wants a
rate asks twice and divides.

The host knows a process by the one that started it and by its process
group, so one that left both is not listed. The answer is an error when the
system has no `ps`.

### `invoke` (request, front end to host)

```json
{"jsonrpc":"2.0","id":3,"method":"invoke","params":{"name":"models"}}
```

Calls a function the session's provider described, with `params` if it
takes any. The host relays the call and the answer without
reading either. A function that
an option names in `values` answers with `{"values": [{"value", "label",
"description"}]}`; any other answers with JSON of its own.

A front end that lists the values of a parameter calls the function its
`values` names with what was given for the parameters before it, those the
function takes, so what it lists can depend on them: after the `provider`
of `use`, the models of that provider.

With `"target": "host"` the call goes to a function of the host instead; see
[Functions of the host](#functions-of-the-host). With `"target":
"extension"` and `"extension": "notes"` it goes to a function of that
extension, which answers and talks as a provider's does.

Runs do not keep `describe` and `invoke` waiting: a provider answers one
request at a time, so the host starts another process of it when every one
it has is busy.

A function of a provider or of an extension can talk with the person
while it works, as a login does. What it says arrives as `text` events whose `invoke` is the id of this
request, and what it asks as an [`ask`](#ask-request-host-to-front-end).
It takes as long as the person does; `cancel` with its `invoke` gives it
up.

### `ask` (request, host to front end)

```json
{"jsonrpc":"2.0","id":2,"method":"ask","params":{"invoke":3,"text":"Paste the code the page shows","secret":true}}
```

A question for the person, from the function of the `invoke` request `invoke`.
The front end shows it and answers with what the person typed:

```json
{"jsonrpc":"2.0","id":2,"result":{"text":"4711-0815"}}
```

or with an error when the person declines. With `secret` the answer, such as
a password, is not shown while it is typed, nor kept afterwards. A front end
that is not following that `invoke` answers with an error. The host does not
record questions or answers.

A tool the model called can ask too, while it works: a tool of an extension
that asks before it runs a command, for one. The question then names no
`invoke`, but the run, its session, and the tool:

```json
{"jsonrpc":"2.0","id":5,"method":"ask","params":{"run":4,"session":"517cc41a","name":"bash","text":"Run `rm -rf build`?"}}
```

An error leaves the tool to decide what no answer means, and the run goes
on; so a front end nobody is at, such as one in a script, answers with one.
The question is over once it is answered or its run ends.

### `cancel` (notification, front end to host)

```json
{"jsonrpc":"2.0","method":"cancel","params":{"run":7}}
```

Stops the run whose `run` request had the id `run`; without it, the run in
progress. Its `run` request is still answered, with the `cancelled` status.
The session stays usable.

With `invoke` instead, it gives up a function in progress, named by the id
of its `invoke` request, which then answers with an error.

### `steer` (request, front end to host)

```json
{"jsonrpc":"2.0","id":9,"method":"steer","params":{"run":7,"text":"use the v2 endpoint instead"}}
```

Tells a run something while it works: the run whose request had the id
`run`, or without it the run in progress. The text reaches the model
before its next request, as the user's words, and the run's objective stays
as it was. If the model was about to finish, the run goes on so the model
reads it. `files` go with the text, or alone, as they do with `run`.

The result, `{}`, arrives once the text is recorded for the model. An error
means it never will be: the run is not in progress, or it ended first. A front end can offer the text as a new `run`
then.

### `event` (notification, host to front end)

```json
{"jsonrpc":"2.0","method":"event","params":{"type":"text","run":7,"session":"4cf0261c","text":"Let me look"}}
```

What is happening in a run. `run` is the id of its `run` request and
`session` the session it works in, which tells a front end the id of a new
session from the run's first event. A provider's diagnostics belong to no
run and carry neither; the work of `compact` carries only `session`. `type`
selects the other fields:

| `type` | Fields | Meaning |
|---|---|---|
| `context` | `sections` | Ambient context sent to the model, by section name. |
| `text` | `text` | A piece of the model's visible answer, in order. With `invoke` instead of `run`, something a function of a provider or of an extension says while it works. |
| `tool_started` | `name`, `args` | The agent calls a tool. |
| `tool_progress` | `name`, `text` | What a call in progress says it is doing, when its tool says. Not kept, and not in a history. |
| `tool_finished` | `name`, `result`, `failed` | The call ended; `result` is what the model receives. |
| `turn` | `usage`, `context`, `window` | One model response finished. `usage` is what it cost; `context` is how many tokens the conversation takes now; `window` is how many the model holds, when the provider said. |
| `log` | `text`, `source` | A diagnostic. `source` is `provider` for the provider's own output, `extension` for an extension's, which starts with the extension's name, and `host` for what the host has to say, such as a request it retried or one that missed the provider's cache. |
| `objective` | `text`, `files` | The objective a run was given, and the paths of the files given with it. Only in a [history](#history-request-front-end-to-host). |
| `steer` | `text`, `files` | What the person told a run while it worked, and the files given with it. Only in a history. |
| `ended` | `status`, `text`, `took` | How a run ended, with the `status` of a run result, and `text` saying why a failed run failed. `took` is how long the run took, in milliseconds, from what it was prepared with to its end, or from where it was resumed; absent when the session does not know. Only in a history. |

A front end ignores event types and fields it does not know. New ones may be
added without a new protocol version.

## Functions of the host

Some things a person wants from any front end have nothing to do with the
provider: changing provider, seeing what a conversation has cost,
quitting. The host offers them as functions, described the same
way a provider describes its own, so a front end can turn them into
commands, menu entries, or buttons without knowing them beforehand. A host
that gains a function gives every front end a new command.

They arrive in `initialize`, as `functions`, each with a `name`, a
`description`, `params`, and a `group`. A parameter marked `optional` may be
left out; the table below shows those with a `?`. A function with a
`confirm` text cannot be undone: a front end shows that text and calls the
function only after the person agrees. A function marked `lists` is there
to list the values a parameter of another function takes, the one that
names it in `values`: a front end calls it for that parameter's values, and
need not offer it as a command of its own. They are called with `invoke`
and `"target": "host"`:

```json
{"jsonrpc":"2.0","id":5,"method":"invoke",
 "params":{"target":"host","name":"use","params":{"provider":"openai","model":"gpt-x"}}}
```

Parameters are an object of text values. Every answer has the same shape:

```json
{"text": "using openai/gpt-x",
 "values": [],
 "state": {"dir": "/home/me/project", "session": "4cf0261c", "title": "fix the failing test", "provider": "openai", "model": "gpt-x"}}
```

- `text` is the outcome in words, for a person.
- `values` is set by a function that lists something, in the shape a
  provider's value functions use: `value`, `label`, `description`; and by
  `branch`, which answers with the session it made.
- `state` is what the front end is attached to after the call: the
  directory, the session and its title, both absent until the first run
  makes the session, and the provider and the model. A function may have
  changed the last three, so a front end takes them from here instead of
  remembering them.

`group` says what a function acts on, so a front end can list them apart:

- `system`: rumbo itself, the same for every session and provider. What a
  session chooses for itself wins over its settings there.
- `session`: the host's session.
- `provider`: the providers, how each is started, and what is set for
  each: the model a new session starts with, and its configuration, which
  holds the option values it gets with every request.
- `extension`: the extensions, how each is started, what is set for each,
  and what each gives the model. A change to one applies to the runs that
  start after it, and may change the functions the extensions offer, so a
  front end asks `describe` again before it offers them.

A front end should not take a group it does not know for an error; more may
be added.

The functions of this version, by group:

| Function | Group | Parameters | What it does |
|---|---|---|---|
| `config` | system | | Shows what is chosen and what applies, the session's choice first, then the system settings, the providers, and the front ends, each value with where it comes from: the session, `config.yaml`, rumbo's default, or how rumbo has a built-in program or a plugin brings it. It starts nothing, so a program's own defaults are not in it. |
| `system-set` | system | `change` | Changes a system setting, as `name=value`; an empty value gives it back to its default. It is checked first, and applies to the runs that start after it; `default_provider` and `frontend` from the next start. |
| `system-values` | system | | Lists the changes `system-set` takes. Marked `lists`. |
| `processes` | system | | Shows what the `processes` request answers, for a person: a line for each process of the host, under the one that started it, with its memory and its processor time, and what they use together. |
| `quit` | system | | Stops the providers and ends the host, which closes the connection. A run in progress is cancelled. |
| `status` | session | | The session, the model, the size of the context, what was spent, and how much of the input came from the provider's cache. |
| `skills` | session | | Lists the skills the model is told of in the session's directory, and those left out, with why. |
| `branch` | session | `point`? | Makes a branch of the session: a new session with a copy of it, as it is, or as it was before the person's message numbered `point`. The host stays in its session, which is left as it is, and answers with the branch in `values`, its id as the `value`: another host goes on in it, started with `-s` and that id. The files stay as they are. Without `point`, it answers with an error while a run works. |
| `branch-points` | session | | Lists the person's messages in the session, by number, which a branch can start before. Marked `lists`. |
| `rename` | session | `title` | Gives the session a title of the person's own. |
| `use` | session | `provider`, `model` | Changes the provider and the model of the session for the tasks that follow. The session goes on, and keeps them. Options chosen in it for another provider are dropped. |
| `session-set` | session | `change` | Chooses, as `name=value`, a value of one of the provider's options for the session, which keeps it over the provider's configuration; an empty value gives it back. The provider is asked what it describes, and an option it does not describe, or a value it does not take, is refused. |
| `session-values` | session | | Lists the changes `session-set` takes: the values of the options of the session's provider, those in force marked. Marked `lists`. |
| `compact` | session | | Replaces the conversation with a summary now. |
| `providers` | provider | | Lists the providers there are: those plugins bring, rumbo's own among them, and those registered. |
| `provider-models` | provider | `provider`? | Lists the models a provider offers, asking it; without a `provider`, the session's, with the one it uses marked. The `model` of `use` lists its values with it. |
| `provider-show` | provider | `provider`? | Starts a provider and shows each of its settings, its model, the fields of its configuration, and its options, with the value that applies and where it comes from, its own defaults included, and what it offers. Without a `provider`, the session's, with what the session chose over the rest. Also the test that it works. |
| `provider-set` | provider | `provider`, `change` | Sets, as `name=value`, a provider's model, a field of its configuration, or one of its options; an empty value gives it back to its default. The provider is started to check it: a name it does not describe, a value of another type or not among those it lists, and a configuration it does not start with are refused, and nothing is kept. |
| `provider-values` | provider | `provider` | Lists the changes `provider-set` takes for a provider: its models, and the values of its fields and options. Marked `lists`. |
| `provider-add` | provider | `name`, `command` | Registers a provider. The command is the program and its arguments, separated by spaces. The provider is started, which is the test that it works; one that does not start is not registered, and neither is one whose name the configuration file already has. |
| `provider-rm` | provider | `provider` | Removes a provider the user registered, or what they chose for one a plugin brings, which stays. Asks to be confirmed. |
| `extensions` | extension | | Lists the extensions there are: those plugins bring and those registered. |
| `extension-show` | extension | `extension` | Starts the extensions and shows how one is started, what is set for it, the tools of rumbo's it replaces, its sections, its functions, and its tools, with what declaring them adds to every request. Also the test that it works. |
| `extension-set` | extension | `extension`, `change` | Sets, as `name=value`, a field of an extension's configuration, or `replaces`, the tools of rumbo's it takes the place of, separated by commas; an empty value gives it back. The extensions are started to check it, and a configuration it does not start with, or a tool it replaces and does not declare, is refused, and nothing is kept. |
| `extension-values` | extension | `extension` | Lists the changes `extension-set` takes for an extension: the fields set for it, with the value in force, and `replaces`, with the tools it can replace. An extension does not describe its fields, so one not set yet is typed by name. Marked `lists`. |
| `extension-add` | extension | `name`, `config`?, `replaces`?, `command` | Registers an extension. The command is the program and its arguments, separated by spaces; `config` is its configuration, as a JSON object, and `replaces` the tools of rumbo's it takes the place of, separated by commas. It is started with the others, which is the test that it works; one that does not start, or whose tools the model cannot be given with theirs, is not registered. |
| `extension-rm` | extension | `extension` | Removes an extension the user registered, or what they chose for one a plugin brings, which stays. Its tools are gone from the next run. Asks to be confirmed. |

A front end should read the list from `initialize` and not from this table:
the table is what the host offers today.

The functions are answered while a run works, but for the two that need
the conversation still: `compact`, and `branch` without a `point`, answer
with an error then. `use` and `session-set` change what the session's next
runs use, while a run in progress keeps what it started with.

## What the host guarantees

- **It never uses the terminal.** Everything the user should see is an event
  or a result. A front end can own the screen completely.
- **It never acts on the terminal's interrupt.** Ctrl-C is the front end's to
  interpret; `cancel` is how to stop a run.
- **Everything is recorded.** The session is stored by the host as it
  happens, so a front end keeps no state it would need to restore.
