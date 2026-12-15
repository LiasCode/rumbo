# rumbo

A minimal agent harness, extensible by design.

> [!WARNING]
> rumbo is being rewritten in Rust, one layer at a time, and this branch
> holds only what has been rewritten so far: the core, which is the agent
> loop and the tools the model acts with, and the providers, which are how
> the loop reaches a model. There is no program to use yet, only an
> example that runs one task. The version written in Go, which can be
> used, is in the `main` branch.

rumbo gives the model four tools of its own (`read`, `write`, `edit`, and
the system's shell) and a short system prompt. It has no plan mode, no
subagents, and no permission prompts: a shell reaches everything else, and
what a task needs comes from the task and your instructions.

[docs/architecture.md](docs/architecture.md) says how it is put together,
[docs/glossary.md](docs/glossary.md) what its terms mean, and
[docs/protocol.md](docs/protocol.md) how to write a provider.

## Try it

With a provider, which is any program that speaks the Agent Provider
Protocol, a model works on one task in the current directory:

```sh
cargo run -p rumbo-provider --example ask -- <model> "<task>" <provider command...>
```

rumbo gives the model your rights: it reads, writes, and runs commands as
you, without asking and without a sandbox.

## Checks

```sh
make check
```

It formats, lints for Linux, macOS, and Windows, tests, and builds. Only
Linux is used and tried by hand; the tests run on macOS and Windows in
continuous integration alone.
