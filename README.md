# rumbo

A minimal agent harness, extensible by design.

> [!WARNING]
> rumbo is being rewritten in Rust, one layer at a time, and this branch
> holds only what has been rewritten so far: the core, which is the agent
> loop and the tools the model acts with; the providers, which are how the
> loop reaches a model; the protocol that connects a front end, which is
> how a person reaches the loop; the sessions, which are how a conversation
> is kept; the agent, which puts them together and is the harness; and the
> `rumbo` program, which starts it with what you chose. The program does
> less than the one written in Go, which is in the `main` branch: see
> [what is not there yet](#what-is-not-there-yet).

rumbo gives the model four tools of its own (`read`, `write`, `edit`, and
the system's shell) and a short system prompt. It has no plan mode, no
subagents, and no permission prompts: a shell reaches everything else, and
what a task needs comes from the task and your instructions.

[docs/architecture.md](docs/architecture.md) says how it is put together,
[docs/glossary.md](docs/glossary.md) what its terms mean,
[docs/protocol.md](docs/protocol.md) how to write a provider, and
[docs/frontend-protocol.md](docs/frontend-protocol.md) how to write a front
end.

## Use it

```sh
cargo build --release    # the program is target/release/rumbo
```

rumbo works in the directory it is started in, with a provider, which is
any program that speaks the Agent Provider Protocol, for a front end, which
is any program that speaks the Agent Frontend Protocol:

```sh
rumbo [flags] [objective]   # start the front end chosen, and be its host
rumbo serve [flags]         # be the host of the front end that started rumbo
rumbo help                  # the flags
```

What it starts is what you chose in `config.yaml`, in rumbo's directory:
`RUMBO_HOME`, or `.rumbo` in your home directory. It is the file the rumbo
written in Go keeps, with its sessions and its plugins, so both work with
the same ones. This rumbo only reads it:

```yaml
system:
  default_provider: local
  frontend: mine
providers:
  local:
    command: [/path/to/provider]
    model: qwen3-coder
    config:
      base_url: http://localhost:11434/v1
frontends:
  mine:
    command: [/path/to/frontend]
```

rumbo gives the model your rights: it reads, writes, and runs commands as
you, without asking and without a sandbox.

## What is not there yet

- A front end and a provider of rumbo's own: both have to be registered,
  or brought by a plugin already added.
- The commands that show and change what is chosen, and the sessions:
  `sessions`, `config`, `system`, `provider`, `frontend`, `plugin`, `log`,
  `request`, and the rest. The file is edited by hand.
- Extensions, skills, the `computer` tool, and your instructions.
- Summarizing a conversation that got long: `compact_at` is not read.
- The functions of the host a front end offers, but for `quit`, and the
  functions of a provider, such as signing in.

Each layer has an example that uses it alone, for whoever builds on one:
`cargo run -p rumbo-provider --example ask`, `-p rumbo-session --example
task`, `-p rumbo-frontend --example host`, and `-p rumbo-agent --example
serve`. Each says in its first lines what it takes.

## Checks

```sh
make check
```

It formats, lints for Linux, macOS, and Windows, tests, and builds. Only
Linux is used and tried by hand; the tests run on macOS and Windows in
continuous integration alone.
