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
3. Press **Ctrl Enter** to choose participants and a trusted check. Review the project and billing settings before starting. The coordinator can then plan, run independent tasks concurrently, request repairs and inspect the integrated result.
4. Use **Records & checks** to filter commands, outputs, usage and checker evidence. Click a session to bring it into view. The double chevron changes its display priority. A message sent while agents work queues one follow-up for the next successful checkpoint.
5. Select the latest saved run to continue using the same orchestrator. Earlier records remain readable. Start a new window for a separate goal or another project.

| Shortcut | Action |
| --- | --- |
| Ctrl Shift N | Open another workflow window |
| Ctrl Shift T | Add a PowerShell pane |
| Ctrl Shift K | Focus the orchestrator |
| Ctrl Enter | Review a goal or queue a follow-up |
| F11 | Toggle full screen |
| Escape | Restore the pane layout |

## What gets changed

Code creates a worktree on `kivuno/<run-id>`. The original checkout stays on its current branch. The host accepts scoped text replacements and new files. It rejects file deletion requests, empty replacements, hidden paths, ambiguous matches and overlapping task ownership. Changes stay staged in the worktree unless you enable push. Find the path in the orchestrator log or open the worktree from Records.

The default check is `git diff --cached --check`. Enable **Push** for a run to commit and push the verified tree to its own branch on the displayed GitHub origin. This requires one of the executable test presets. Existing Actions workflows must listen for pushes to `kivuno/**` to deploy. Kivuno does not create deployment credentials, merge into main or edit CI workflows. With an authenticated GitHub CLI it checks matching push runs for about 45 seconds. A successful push alone says nothing about deployment health.

**Use trusted projects only.** Tests run as the local user. Repository code, test dependencies and external Actions can have side effects, including deletion and charges. A Git worktree is not an operating system sandbox. Disable paid overages and verify free capacity before approving a run. The app excludes inherited provider API keys from managed CLI environments and has no purchase or billing integration. It cannot enforce external spending limits.

## Records and privacy

Profiles, CLI state, working copies and plaintext run records live in `%LOCALAPPDATA%\KivunoCode`. Keep that directory private. CLI sign-in material stays under provider control. Prompts, commands, file contents and test output can contain sensitive data. Participating providers can receive project context, other agents' results and review evidence. Avoid secrets in the project or prompts. Manually typed shell sessions do not get transcribed by Kivuno.

The account tab shows tokens for the selected run, live turns in the current window and the limits that the CLI reports. Missing quota data is shown as unavailable. The installed skills and plugins inventory is informational. Restricted worker turns may not use those capabilities.

The current version restores records and starts a new turn using saved provider session IDs where available. It does not keep shell processes alive after exit. An interrupted run needs review before continuing. If a push outcome is unknown, inspect the commit on GitHub and start a new workflow after reconciliation. Do not replay it blindly.

## Development

```powershell
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
cargo run --locked -- --smoke
```

The smoke test opens a hidden WebView, sends a fixed command to a real PowerShell PTY and checks the returned marker. Run `cargo test --locked signed_out_clis -- --ignored` with both CLIs installed to check empty profiles without signing in. The multi-agent tests use deterministic fixture replies and real temporary Git worktrees.

See the [design and research notes](docs/design.md) for account handling, the MEGAZERG workflow and its limits.
