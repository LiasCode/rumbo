# Evaluation set

Ten small tasks that rumbo is run on, to measure a change instead of
guessing at it. Most are programming tasks because those are easy to check
exactly; what they exercise is general: the tools, the context, staying on
the task, and stopping when it is done.

| Task | What it measures |
|---|---|
| `fix-bug` | Finds and fixes a defect from a failing test, without editing the test. |
| `add-flag` | Adds a feature and keeps the existing behaviour. |
| `stay-in-scope` | Does exactly what was asked in code that invites unrequested cleanup. |
| `signature-change` | Follows a change through every caller in other files and packages. |
| `follow-instructions` | Applies the project's `AGENTS.md`, which the harness provides as context. |
| `python-fix` | Finds a bug that only shows in the program's output, by running it. |
| `large-file` | Edits one line of a file much larger than a read window. |
| `answer-only` | Answers a question without changing anything. |
| `given-image` | Looks at a file given by its path, an image, which `read` shows. The objective names it as a front end's `files` do. |
| `given-pdf` | Reads a file given by its path that `read` does not show, a PDF, by other means. |

## Running

Run from the repository root on Linux or macOS with Git, Bash, Python 3
and Go 1.22 or newer (for the fixture projects, not for rumbo):

```sh
cargo run -p rumbo-evals -- -selftest  # no model needed
cargo build --workspace --release
target/release/rumbo-evals -model anthropic/claude-opus-5-5
target/release/rumbo-evals -model anthropic/claude-opus-5-5 -task scope -runs 3
target/release/rumbo-evals -model anthropic/claude-opus-5-5 -out /tmp/results.jsonl
target/release/rumbo-evals -model anthropic/claude-opus-5-5 -set compact_at=2%
```

Use `-binary <path>` to compare another build instead of `target/release/rumbo`.
`-timeout` accepts whole seconds, minutes or hours (default `10m`). `-keep`
retains successful runs too. The self-test checks both the untouched project
and the reference solution; it does not measure a model.

`-set key=value` applies a rumbo setting to every run. It is how a mechanism
that small tasks never reach on their own gets exercised: with `compact_at`
set that low, a task whose context grows past it is summarized and
continued mid-way, and still has to pass. Which tasks grow that far depends
on the model: with `claude-haiku-5-5`, only `follow-instructions` did.

A real run calls the model and costs tokens. Model output varies between
runs: use `-runs` before reading much into a single pass or failure.

Each run gets a fresh copy of the task's project and its own settings and
sessions. rumbo loads the project's instructions and skills but not the
user's: the runner points `RUMBO_AMBIENT_DIR` at a fresh path on both
Linux and macOS. It carries over the selected provider's configuration
from `config.yaml` and leaves provider credential lookup unchanged. This
isolates ambient context, not filesystem access or the provider's account.

## Reading the report

Each run writes a JSON line to stdout and, with `-out`, appends it to the
named file. `passed` requires a successful agent exit and a passing check.
`exit_code` is 130 on timeout. Compare `turns`, `tool_calls` and `compactions`
alongside `seconds` and the token counts. `input_tokens` includes cache writes;
`cached_tokens` counts cache reads. The totals include compactions.

The working directory of a failed run is kept, and its path printed. It holds
the project as the agent left it (`repo/`), the answer (`output.txt`), the
progress (`progress.txt`), what was chosen for the run (`config.yaml`), and
the session (`data/sessions/<session>/entries.jsonl`, one entry to a line).

## Adding a task

A task is a directory under `tasks/`:

| File | Purpose |
|---|---|
| `repo/` | The project the agent works in. |
| `objective.txt` | What the agent is asked, worded as a user would. |
| `check.sh` | Run in the project afterwards; exits zero when the result is right. |
| `solution.sh` | A reference solution, run in the project. Used only by `-selftest`. |
| `setup.sh` | Optional. Run in the project before it is committed, to generate files. |

Checks and solutions get two variables: `RUMBO_EVAL_TASK`, the task's
directory, and `RUMBO_EVAL_OUTPUT`, the file with the agent's answer. The
starting commit is tagged `eval-base`, so a check can see everything the agent
changed with `git diff eval-base`, even if the agent made commits.

Rules for a good task:

- It measures one thing, and the check's first comment says which.
- The check judges the result, not the route: what the files and the program
  do, not which tools were called.
- The check also rejects the wrong shortcuts, such as editing the test.
- Anything the check needs that would give the answer away stays outside
  `repo/` (see the `hidden_test.go.txt` files).
- `cargo run -p rumbo-evals -- -selftest` passes: the check fails on the untouched project
  and accepts the reference solution.
