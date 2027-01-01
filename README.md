# Kivuno_Code

A Windows coding terminal built in Rust. Open PowerShell beside a single orchestrator, connect your own Codex and Claude Code profiles and follow each assignment in its own pane.

![Workspace preview with an example project path](docs/workspace.png)

## Start

Install Rust stable with the MSVC toolchain, Git for Windows and WebView2. The UI is embedded in the executable. Node is only needed for projects using Node tests. Install the official `codex` or `claude` executable on PATH for the profiles you plan to use.

```powershell
cargo install --path . --locked
kivuno D:\projects\your-repo
```

Running `kivuno` without a path opens the current folder in full screen. Use `--windowed` for a regular window. Open a clean Git checkout with an initial commit for Code. Research also works in an ordinary folder.

1. Open **a.i providers** and choose **Add subscription**. Pick the provider, a local name and an optional model ID. Finish the official sign-in flow in your browser. Each profile has its own home and account tab.
2. Choose **Code** or **Research**. Select the orchestrator or leave it on **Auto**. Describe the outcome and how to verify it. Try “Find where the CLI parses arguments. Add a regression test for an empty argument. Keep the public flags unchanged.”
3. Press **Ctrl Enter** to choose participants and a trusted check. For a test suite, name its folder and any test IDs that must pass. Review the project and billing settings before starting. The coordinator can then plan, run independent tasks concurrently, request repairs and inspect the integrated result.
4. Use **Records & checks** to filter commands, outputs, usage and checker evidence. Click a session to bring it into view. The double chevron changes its display priority. A message sent while agents work queues one follow-up for the next successful checkpoint.
5. Select the latest saved run to continue using the same orchestrator. Earlier records remain readable. Start a new window for a separate goal or another project.

| Shortcut | Action |
| --- | --- |
| Ctrl Shift N | Open another workflow window |
| Ctrl Shift T | Add a PowerShell pane |
| Ctrl Shift K | Focus the orchestrator |
| Ctrl Enter | Review a goal or queue a follow-up |
| F11 | Toggle full screen |
| Escape | Restore the pane layout. In a terminal it goes to the program there. |

## What gets changed

Code creates a worktree on `kivuno/<run-id>`. The original checkout stays on its current branch. A project folder below the top of its repository is edited and tested in the matching folder of the worktree. The host accepts scoped text replacements, new files and text for empty files. It rejects file deletion requests, empty replacements, hidden paths, files that Git ignores, names with `~`, ambiguous matches and overlapping task ownership. Changes stay staged in the worktree unless you enable push. Find the path in the orchestrator log or open the worktree from Records.

The default check is `git diff --cached --check`. It finds whitespace errors and conflict markers. A run that uses it is reported as **Format checked · no behavioral verification**. Enable **Push** for a run to commit and push the tested tree to its own branch on the displayed GitHub origin. This requires a qualified result from one of the executable test presets. Existing Actions workflows must listen for pushes to `kivuno/**` to deploy. Kivuno does not create deployment credentials, merge into main or edit CI workflows. With an authenticated GitHub CLI it checks matching push runs for about 45 seconds. A successful push alone says nothing about deployment health.

### What counts as tested

You declare the suite, its folder, required test IDs and the fewest passing tests before any agent starts. Each execution counts separately toward the minimum if it passes. When tests share a required ID, every one must pass. The host records the outcome of each test through its own `unittest` runner, a `node --test` reporter or a libtest log. It does not read results from console output. `check.json` in the run folder holds the receipt with the exact Git tree, command, counts and outcome of every test.

A run is stopped, and nothing is pushed, when any of these apply.

- No test was discovered, every test was skipped or no test passed.
- A test failed or raised an error, or the command reported failure.
- A discovered test has no result, for example because a test ended the process with status 0.
- A required test is missing, skipped or an expected failure.
- The interpreter is unavailable or left no structured result.
- The staged changes have a whitespace error or a conflict marker.
- A Python test imported a project file from another checkout, or a direct Python subprocess used paths from another checkout without import tracking. After `pip install -e`, imports are directed to the tested tree.
- The command, with any build, took more than 30 minutes.
- The staged tree or a tracked file changed, or an untracked file was present before the tests. Untracked files that the tests leave are moved to the run folder.
- Git was told to skip a file or to assume that it is unchanged, so the tree does not show what was tested.

| Suite | Folder | Test ID |
| --- | --- | --- |
| Python | Passed to `unittest discover -s`. The project root does not reach nested folders without packages. | `test_module.TestClass.test_name` |
| Node | Runs every `.js`, `.cjs` and `.mjs` file below it. The project root runs only the names that `node --test` finds itself, such as `test/` and `*.test.js`. A file without a `test()` call does not count as a pass. | `tests/math.js > group > name` |
| Cargo | Holds `Cargo.toml`. Doctests must pass but are not counted. A custom harness must pass but is not counted. The project root runs the packages that plain `cargo test` selects, which can leave out workspace members. | `crate_or_test_target::module::name` |

Python child import tracking uses the inherited `PYTHONPATH` and `sitecustomize`. Run children in the tested tree and keep the runner's environment, including `PYTHONPYCACHEPREFIX`. Kivuno leaves custom environments alone. When the startup hook is disabled, Kivuno checks direct Python `subprocess` launches for a working directory, script or `PYTHONPATH` entry in another checkout. It cannot observe all imports inside isolated children, shell wrappers or interpreters started with `-E`, `-I` or `-S`.

A worktree holds committed files only. Ignored dependencies such as `node_modules` and the content of submodules are missing. Open the worktree in a terminal pane, install them there and send a follow-up. Name the tests that cover a change as required, because a suite can pass without reaching the changed code.

A Research run has no unit test requirement. Each task must cite a criterion, a source and an observation, which a checker session then reviews. The receipt is labelled as acceptance evidence and cannot authorize a push. Test code runs with your permissions, so this protects against empty or misreported suites and not against hostile code that rewrites its own runner.

**Use trusted projects only.** Tests run as the local user. Repository code, test dependencies and external Actions can have side effects, including deletion and charges. A Git worktree is not an operating system sandbox. Disable paid overages and verify free capacity before approving a run. The app excludes inherited provider API keys from managed CLI environments and has no purchase or billing integration. It cannot enforce external spending limits.

## Records and privacy

Profiles, CLI state, working copies and plaintext run records live in `%LOCALAPPDATA%\KivunoCode`. Keep that directory private. CLI sign-in material stays under provider control. Prompts, commands, file contents and test output can contain sensitive data. Participating providers can receive project context, other agents' results and review evidence. Avoid secrets in the project or prompts. Manually typed shell sessions do not get transcribed by Kivuno.

The account tab shows tokens for the selected run, live turns in the current window and the limits that the CLI reports. Missing quota data is shown as unavailable. The installed skills and plugins inventory is informational. Restricted worker turns may not use those capabilities.

The current version restores records and starts a new turn using saved provider session IDs where available. It does not keep shell processes alive after exit. An interrupted run needs review before continuing. If you correct a file that an agent changed, stage or commit your version in the worktree. A follow-up is refused while such a file differs from both its record and the Git index. If a push outcome is unknown, inspect the commit on GitHub and start a new workflow after reconciliation. Do not replay it blindly.

## Development

```powershell
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
cargo run --locked -- --smoke
```

The smoke test opens a hidden WebView, sends a fixed command to a real PowerShell PTY and checks the returned marker. Run `cargo test --locked signed_out_clis -- --ignored` with both CLIs installed to check empty profiles without signing in. The multi-agent tests use deterministic fixture replies and real temporary Git worktrees. The evidence tests also need `python` and `node` on PATH. They push only to a temporary local repository. To check a real nested suite, set `KIVUNO_MEGAZERG` to a clean [MEGAZERG](https://github.com/dakiemdarktharr/MEGAZERG) clone and run `cargo test --locked megazerg_checkout -- --ignored --nocapture`.

See the [design and research notes](docs/design.md) for account handling, the MEGAZERG workflow and its limits.
