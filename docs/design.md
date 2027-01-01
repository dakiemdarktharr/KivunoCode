# Design notes

## What carries over from existing terminals

| Reference | Useful behavior | Kivuno_Code decision |
| --- | --- | --- |
| [cmux notifications](https://cmux.com/docs/notifications) | Activity belongs to a particular workspace and can direct attention to it. | The sidebar links to the live pane. The orchestrator and records keep blocked outcomes visible. |
| [tmux sessions and panes](https://github.com/tmux/tmux/wiki/Getting-Started) | Sessions, windows and panes have distinct lifetimes. | A desktop process owns one workflow window and its PTYs. Each agent turn has a separate receipt. Shell detach is outside this version. |
| [Zellij session resurrection](https://zellij.dev/documentation/session-resurrection.html) | Restoring a layout and rerunning a command are separate choices. | Opening a saved run reads evidence. Only an explicit follow-up starts more work. |
| [Agent of Empires](https://github.com/agent-of-empires/agent-of-empires) | Worktrees separate concurrent projects. | One worktree per coding workflow. Workers propose edits. The host serializes writes, with no tmux or WSL dependency. |

Rust owns the event loop, the terminal processes, provider adapters, scheduling, storage, patch application and Git operations. Tao and Wry host a local HTML, CSS and JavaScript view. xterm.js renders terminal bytes. Keeping terminal rendering in WebView2 avoids implementing a second terminal emulator in Rust. Navigation is confined to the initial embedded document.

## Provider boundary

The Rust port follows [WWW at 26c20c46](https://github.com/dakiemdarktharr/WWW/tree/26c20c46ee18c38aecade645ed647ea0f95bdd61). Its [Codex client](https://github.com/dakiemdarktharr/WWW/blob/26c20c46ee18c38aecade645ed647ea0f95bdd61/server/codex.ts), [managed environment](https://github.com/dakiemdarktharr/WWW/blob/26c20c46ee18c38aecade645ed647ea0f95bdd61/server/managed-process.ts) and [Claude Code client](https://github.com/dakiemdarktharr/WWW/blob/26c20c46ee18c38aecade645ed647ea0f95bdd61/server/claude.ts) supply the account contract.

- Codex uses the [app-server](https://developers.openai.com/codex/app-server/) over stdio. The host requests ChatGPT login, waits for the matching completion notification and verifies the account type. It asks for limits, enabled plugins, skills and a default model. Worker turns use read-only `codex exec --json` and native resume IDs.
- Claude uses the [official CLI](https://code.claude.com/docs/en/cli-reference). The user signs in to the unmodified binary via `claude auth login --claudeai`. The host checks `auth status` for a Claude subscription. Restricted turns use stream JSON with Read, Glob and Grep. A separate configuration directory holds each profile. See Anthropic’s [authentication guidance](https://code.claude.com/docs/en/legal-and-compliance). No proxy, token exchange or hosted credential service runs here.
- Availability and quota come from the providers. Auto chooses the eligible profile with the lowest reported primary usage, assigning unknown usage a neutral rank of 50. Equal values keep profile order. The orchestrator is pinned for continuations. A user can start another workflow to switch profiles.

## MEGAZERG execution model

This is a native Rust implementation of the scheduling pattern. It uses its own files and is not a drop-in reader for the Python SQLite ledger.

1. The planner returns 1–8 named tasks with instructions, checks, priorities and prerequisites. The host rejects unknown dependencies, cycles and duplicate IDs. An operating system file lock allows a single active coordinator for a workflow lineage.
2. The host admits up to three ready tasks in a batch. It journals the assignment, attempt and prompt digest before launching the process. The CLI supplies its PID, native session ID, command events and token counts when available. Each provider turn has a ten-minute timeout. The 45-minute dispatch deadline bounds new work.
3. Each worker returns a summary and proposed edits. The host hashes the saved proposal. A fresh checker session inspects that proposal against the task instructions. It prefers another account when available. A separate session on one account can share model biases. Model review is a judgment, not a proof of correctness.
4. A confirmed failure or an unreadable reply permits one repair with the observed defect. Other finished proposals of the same batch are still checked and applied when one fails. A blocked verdict halts progression. The host rechecks bytes, applies accepted proposals through one writer and verifies file digests before dispatching descendants. A dependency receives the accepted summary and can inspect the files.
5. The host runs the declared suite and builds a receipt from recorded test outcomes, tied to the staged tree. Zero effective passes, a missing required test or a changed tree stops the run whatever the exit code says. The final inspection reads the integrated workspace, summaries, file hashes and this receipt. A model verdict cannot replace it. Push is optional. The host checks the receipt against the current tree again, verifies the branch and origin, then records an unknown outcome before pushing a specific commit. After confirmation it records the receipt and queries [GitHub Actions](https://cli.github.com/manual/gh_run_list) using the SHA, branch and push event.

A follow-up is a new plan tied to the previous record. The planner gets the earlier goals and the newest state of each task from the whole workflow. Matching task IDs reuse the earlier profile and native session when available. After two turns in a row fail in a session, the next one starts fresh. Only the most recent record can advance. A stopped or failed job can leave partial work in its isolated directory. Review that directory before continuing. Manual shell commands bypass the agent scheduler.

## Boundaries

The first build targets Windows. Research can use the workspace and sources accessible to the selected CLI under its restrictions. Live web access is not guaranteed. There is no background daemon, remote shell attachment or automatic cost estimator. Host tests run from fixed presets and require trusted code. The runner shares a process with Python tests, so a hostile project could tamper with it. The Rust host prevents direct file deletion through the proposal format. It cannot guarantee the behavior of code that a user authorizes for execution.

## Third-party notices

The WWW adaptation retains the [RELAY MIT notice](../vendor/WWW-LICENSE). The bundled terminal uses [xterm.js 5.5.0](../vendor/XTERM-LICENSE) and [addon-fit 0.10.0](../vendor/FIT-LICENSE). The local SVG paths come from [Lucide 0.468.0](../vendor/LUCIDE-LICENSE).
