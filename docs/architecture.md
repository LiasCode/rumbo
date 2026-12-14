# Architecture

rumbo is a loop around a model, and the things the loop depends on. It is
built in layers, each a crate of its own, so what a layer may know of the
others is what its dependencies say: a layer depends on the ones under it,
and never the other way.

The core is the first layer, and so far the only one. What is built on it
comes next, each as a layer of its own: keeping conversations as sessions,
reaching models through providers, and the front ends a person uses, with
the protocols that let users bring their own.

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

**Agent loop** (`agent.rs`). Asks the model to answer the conversation, runs
the tool calls in the answer, and repeats until the model stops calling
tools. Before each request it adds what the user said to the run meanwhile,
from its `Inbox`. Around that it continues answers cut by the limit on their
length, and stops at once when it is cancelled. It reports what happens to
an `Observer`, as events.

**Model** (`model.rs`). What answers a conversation with its next message.
It is all the loop knows of a model: a request goes in, with the system
prompt, the messages, and the tools, and a message comes out, with why it
ended. Choosing a model, reaching it, retrying a request that failed for a
passing reason, and counting what it cost belong to whoever implements the
trait.

**Tools** (`tool.rs`, `tools/`). What the model can do: read, write, and
edit files, and run commands. The set is small because every declared tool
costs tokens on every request, and a shell already reaches everything else.
A result is text. `read` reads every file the same way, as text, whatever
kind it is. The tools keep a little state: a record of the files the model
has seen, so it cannot replace a file whole without knowing what is in it,
the processes left running in the background, and the files the tools save
for the model. All of it goes when the tools do.

**The operating system** (`tools/os`). What differs between Linux, macOS,
and Windows is kept in one place, with a file per system, so the rest of
the code is the same on all of them: the shell the shell tool runs, bash on
Unix and PowerShell on Windows, and how a program is started in a group of
its own and that group stopped.

## Rules the design depends on

**A layer knows only the layers under it.** The core depends on no other
part of rumbo. What a layer above needs from the loop it gets through the
traits the core defines, and what it needs the loop to know it puts in the
conversation.

**The request is the conversation and nothing else.** The loop sends the
system prompt, the messages, and the tool declarations as they are, and
adds nothing on the way. Anything that should influence the model must be
in the conversation first.

**Each request extends the one before.** The system prompt is constant, the
tools are declared in an order that does not change, and the conversation
only grows at its end. That is what lets whoever answers keep the start of
a request from one to the next.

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
cancelled is dropped, and a command that is cancelled, or that runs out of
time, is stopped together with the processes it started.

**It runs on Linux, macOS, and Windows.** Code that depends on the system
lives only where the architecture says it does, and everything else uses
what is the same on all three. Every check builds the code for each of
them. Only Linux is used and tried by hand; macOS and Windows are checked
by continuous integration alone, so what a test cannot show there has not
been seen to work.
