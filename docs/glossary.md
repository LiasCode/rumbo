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
