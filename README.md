# rumbo

A minimal agent harness written in Rust, extensible by design.

rumbo gives the model four tools of its own (`read`, `write`, `edit`, and
the system's shell) and a short system prompt. It has no plan mode, no
subagents, and no permission prompts: a shell reaches everything else, and
what a task needs comes from the task and your instructions.

[docs/architecture.md](docs/architecture.md) says how it is put together,
[docs/glossary.md](docs/glossary.md) what its terms mean,
[docs/protocol.md](docs/protocol.md) how to write a provider,
[docs/frontend-protocol.md](docs/frontend-protocol.md) how to write a front
end, [docs/extension-protocol.md](docs/extension-protocol.md) how to write
an extension, and [docs/plugins.md](docs/plugins.md) how to write a plugin.

## Install

The installers download the latest stable binary from [GitHub Releases](https://github.com/LiasCode/rumbo/releases)
and verify it against the release's `SHA256SUMS`. They support Linux, macOS
and Windows on AMD64 and ARM64. No compiler or administrator rights are needed.

Linux and macOS (requires `curl`, `tar` and `sha256sum` or `shasum`):

```sh
curl -fsSL https://raw.githubusercontent.com/LiasCode/rumbo/main/install.sh | sh
export PATH="$HOME/.local/bin:$PATH"
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/LiasCode/rumbo/main/install.ps1 | iex
$env:Path = "$env:LOCALAPPDATA\Programs\rumbo;$env:Path"
```

Those `PATH` changes last for this terminal. Add the directory to your
shell profile or Windows user Path to make the change permanent. The
installers replace the binary, not your configuration or sessions.

```sh
rumbo version                # check the installed version
rumbo update                 # latest stable release
rumbo update 0.15.0          # a specific published release
```

`rumbo update` uses the installer built into the program and only replaces
binaries in the locations above. You can also rerun the installer.

### Other installation methods

- **Manual:** download the archive for your system and `SHA256SUMS` from
  the same release. Compare the archive's SHA-256 using `sha256sum`,
  `shasum -a 256` or `Get-FileHash`, then extract `rumbo` (`rumbo.exe` on
  Windows) into a directory on your `PATH`.
- **Cargo:** install from the repository with a current Rust toolchain.
  Repeat with `--force` to reinstall. Add `--tag v0.15.0` to build that release.

```sh
cargo install --git https://github.com/LiasCode/rumbo.git --locked rumbo-cli
```

From a local checkout, use `cargo install --path crates/cli --locked` or
`cargo build --release --locked` to build `target/release/rumbo` in place.

## Use it

For a separate profile, set `RUMBO_HOME` to an empty directory and unset
`RUMBO_CONFIG`, `RUMBO_DATA` and `RUMBO_AMBIENT_DIR`.

[The evaluation set](evals/README.md) compares builds on the same ten
projects. Its self-test needs no account. A version tag matching `Cargo.toml`
builds native archives for Linux, macOS and Windows on AMD64 and ARM64.
The release workflow checks all six packages and prepares a draft with
SHA-256 checksums and notes from `CHANGELOG.md`.

rumbo works in the directory it is started in, with a provider, which is
any program that speaks the Agent Provider Protocol, for a front end, which
is any program that speaks the Agent Frontend Protocol:

```sh
rumbo [flags] [objective]   # work on it, in the front end chosen
rumbo serve [flags]         # be the host of the front end that started rumbo
rumbo sessions              # the sessions of this directory, to continue with -s
rumbo log <session>         # all that one holds
rumbo request <session>     # what the model was last sent in it
rumbo skills                # the skills the model is told of here
rumbo help                  # the flags
```

At a terminal the default front end is `tui`. You can also select it with
`rumbo -f tui`. It shows the conversation as it happens, with a composer
under it. It highlights code by language and fits Markdown tables to the
terminal width. Type `/` for commands such as `/use` to change the model.
Write while it works to tell it something more, press Esc to stop it, and
scroll through the conversation with PgUp or the mouse's wheel. `/help`
says the rest.

`/sessions` finds a session of this directory, or of any with Tab, and goes
to it without leaving the terminal UI. `/new` starts a new one, and
`/branch` goes on in a copy of the one you are in. One session is open at a
time: the one you leave is closed, with the commands the model left running
in it, and you are asked first when something is in progress.

Without a terminal it is `plain`, which writes the model's answer to stdout
and what happens meanwhile to stderr, so it fits a pipe or a script:

```sh
rumbo "why does the build fail?"
git diff | rumbo -m <model> > review.txt
rumbo -c "and fix it"       # in the session of before
```

What it starts is what you chose. Three providers come with it: `anthropic`,
for the Claude API; `openai`, for OpenAI's and for the many servers that
speak it; and `chatgpt`, for your ChatGPT plan:

```sh
export ANTHROPIC_API_KEY=...                    # or /login, at a terminal, once it is chosen
rumbo provider models anthropic
rumbo provider set anthropic model=<model>
rumbo system set default_provider=anthropic
```

Any other is added with its command, and so is one more of rumbo's own, such
as a server on your machine beside OpenAI's. `{self}` is rumbo itself:

```sh
rumbo provider add -config '{"base_url":"http://localhost:11434/v1"}' \
  local '{self}' provide openai
rumbo provider show local                       # what it can be set to
rumbo provider set local model=qwen3-coder
rumbo config                                    # all that is chosen
```

A key comes from the environment, or else from what `/login` kept, which is
in `credentials` in rumbo's directory, readable by you alone. It is never in
what is chosen, nor in a session.

`chatgpt` takes no key: you sign in with ChatGPT, and its requests use what
your plan includes. Over ssh, where your browser cannot come back to rumbo
by itself, you paste the address it ended at:

```sh
rumbo -p chatgpt                                # and there, /login
rumbo provider models chatgpt
rumbo provider set chatgpt model=<model>
```

`rumbo frontend` and `rumbo extension` do the same for those, and a front
end can do it, too. What is chosen is kept in `config.yaml`, in rumbo's
directory: `RUMBO_HOME`, or `.rumbo` in your home directory. Sessions and
plugins live there too. You can edit `config.yaml` directly:

```yaml
system:
  default_provider: local
providers:
  local:
    command: ["{self}", provide, openai]
    model: qwen3-coder
    config:
      base_url: http://localhost:11434/v1
frontends:
  mine:                       # started with: rumbo -f mine
    command: [/path/to/frontend]
```

The model is told of your instructions, in an `AGENTS.md` (or a `CLAUDE.md`)
in rumbo's directory and in the one you work in, and of your
[skills](https://agentskills.io), in `skills` in rumbo's directory, in
`.agents/skills` in the one you work in, and in the plugins you added.

An extension gives the model more tools than rumbo's own, tells it things
when a run starts, and gives you commands. It is any program that speaks the
Agent Extension Protocol, as [examples/extension.py](examples/extension.py)
does. Choose **either** this standalone extension **or** the plugin below.
Both register `notes`, so they cannot be added to the same profile:

```sh
rumbo extension add notes python3 /path/to/rumbo/examples/extension.py
```

An MCP server can be an extension, too. Give `rumbo extend mcp` the command
that starts it, or set `url` for a server that speaks Streamable HTTP:

```sh
rumbo extension add books '{self}' extend mcp /path/to/books-server
rumbo extension add -config '{"url":"https://example.org/mcp","prefix":"docs_"}' \
  docs '{self}' extend mcp
rumbo extension show docs
```

If the server requires sign-in, use `/docs-login` in the terminal. Set
`client_id` if you registered a client yourself. For a fixed token instead,
set `token_env` to the **name** of the environment variable that holds it.
Authentication requires HTTPS except on loopback. `/docs-logout` forgets the
local sign-in. Changes to the tools take effect on the next run.

`/docs-tools` lists the original tool names. By default the model gets all
of them. Use `rumbo extension set docs tools=find,read` to choose just those
two; with the prefix above the model sees `docs_find` and `docs_read`.

A plugin brings programs and skills all at once, from a directory or a Git
repository. Instead of registering `notes` by hand, install
[examples/plugin](examples/plugin) to get it with a meeting notes skill:

```sh
rumbo plugin add /path/to/rumbo/examples/plugin
rumbo plugin show notes
```

rumbo gives the model your rights: it reads, writes, and runs commands as
you, without asking and without a sandbox.

## What is not there yet

- In its terminal UI, more than one session at a time.
- The `computer` tool.

## Rust examples

Four crates have standalone examples. Each file lists the arguments for
`cargo run -p <crate> --example <name> -- <arguments>` at the top:

- `rumbo-provider`: `ask` runs a task with a provider.
- `rumbo-session`: `task` starts or continues a session.
- `rumbo-frontend`: `host` connects a front end to the core loop.
- `rumbo-agent`: `serve` exposes the harness to a front end.

## Checks

```sh
make check
```

It checks formatting, lints for Linux, macOS, and Windows, runs the tests,
and builds in release mode. On Linux it needs a C compiler for cryptography.
CI tests all three systems. Linux and Windows have also been tested by hand.

## Release

```sh
make release                 # the next version
make release VERSION=1.2.3   # a specific one
```

It takes the notes from `Unreleased` in `CHANGELOG.md`, shows them, and asks
once before it starts. The next version is a minor one when there is a `feat`
commit since the last release, and a patch otherwise. It pushes `main`, tags
it once CI passes, and publishes what the release workflow builds. After a
failure, run it again to go on; when the build of a tag fails for something
in the code, fix it and release another `VERSION`, since a tag is not moved.
It needs Python 3.11 or newer and the [GitHub CLI](https://cli.github.com),
signed in.
