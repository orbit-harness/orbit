# RFC 0003 — Document review in the Rust and GPUI desktop client

**Proposed** · Baseline v0.3.3 (`c48bfb9`) · [RFC 0002, Stage 4](0002-orbit-v03-architecture-and-roadmap.md) · [Terminal runtime discussion #17](https://github.com/orbit-harness/orbit/issues/17)

## Decision requested

Can we validate the document pane of `ui/orbit-app` as a small, read-only
[GPUI](https://gpui.rs/) experiment? A reviewer should be able to open a stage
report, inspect a local figure at full size, compare it with the table below
and return to the same paragraph without leaving the task.

This experiment can use local fixtures independently of the terminal runtime
work in #17. The full desktop client still depends on that design. Approval
here would cover the reader experiment only. Shared write actions and terminal
integration would each need a separate review.

## What breaks the review flow today

Consider a stage plan that cites a latency plot in `../assets/startup.svg`.
The reviewer wants to check the slowest sample before responding to a test
request. The [terminal graphics detector](../../crates/orbit-tui/src/graphics.rs)
disables inline graphics under tmux and in ASCII mode. The
[file viewer](../../crates/orbit-tui/src/views/files.rs) directs binary files
to an external editor. The [Markdown renderer](../../crates/orbit-tui/src/markdown.rs)
lays out text for terminal cells. Opening the image separately loses the
surrounding explanation and makes the pending request harder to follow.

![Desktop study with task navigation, a latency plot and a pending test command](assets/0003-document-review.png)

*Interaction study with synthetic data and Chinese labels. The screenshot
comes from an offline HTML mockup. It illustrates the intended layout,
including later actions. GPUI rendering, performance and agent integration
remain untested. The Orbit mark comes from the repository. The screenshot
uses [Lucide and Feather icons](assets/0003-icon-licenses.txt).*

- Select a task, stage document or attachment in the **left sidebar**.
  Keep the current task visible when switching between files.
- In the **center pane**, switch between rendered Markdown and source at the same block.
  Fit or zoom the image, then press Escape to restore focus and scroll position.
  Live, Files and Diff can occupy the same space in later slices.
- Keep the stage, next action and bound roles in the **right sidebar**.
  Later, show the full command, seat and working directory before approval.
  Hide or disable every mutation in the reader experiment.

## First slice — a local reader

Keep `ui/orbit-app` in an isolated Cargo workspace with its own lockfile.
Use path dependencies for shared Rust code. The root workspace and default CLI
build must remain free of GPUI, Zig and terminal-rendering dependencies.

1. Resolve the canonical project and task workspace using existing Orbit
   discovery. Start with read-only v5 fixtures. Leave v4 boards untouched and
   show an explicit unsupported view until their existing reader is wired in.
   Opening a project must never initialize, trust or migrate it.
2. Parse the original Markdown into blocks with source ranges. Reuse the
   existing Markdown parser where practical. Retain headings, tables, fenced
   code, alt text and relative links. Test CJK selection, keyboard focus,
   clipboard fidelity and wide tables before committing to a widget library.
3. Resolve references relative to the document. Allow files only inside the
   selected workspace or its authorized task assets. Validate the resolved
   target at open time, including symlinks. Do not fetch remote resources,
   execute HTML or follow external SVG references. Decode bounded local PNG
   and JPEG files off the UI thread. Rasterize static SVG only with scripts
   and external resources disabled. Fall back to alt text and a reason for
   missing, oversized, invalid or disallowed images.
4. Keep viewport state local to the window. Refresh on file changes, recheck
   the active task before applying background results and discard stale reads.
   A delayed image from task A must never appear in task B.

Run the experiment on macOS first. Record the GPUI revision, platform, build
cost, time to first readable document and peak memory with sample file sizes.
Compare the same fixture at two window widths. If text selection or layout
fails the checks below, revisit the renderer before adding writes. A WebView
would offer browser layout at the cost of a second UI stack and an IPC boundary.

## Future actions must match the TUI

A desktop button can have different effects depending on which entry point
it calls. For example, [the TUI handoff](../../crates/orbit-tui/src/v5_adapter.rs)
records the handoff. The [CLI](../../crates/orbit-cli/src/main.rs) can also
enqueue a wake for a cross-role `ready` or `review` handoff in always-on mode.
Calling the CLI with defaults on Save could start an unintended agent turn.

Before any write support, capture the current behavior in fixture tests.
Extract the UI-independent parts of the adapter, request validation from
[app.rs](../../crates/orbit-tui/src/app.rs) and result types into a small
synchronous Rust module shared by both clients. A separate `orbit-actions`
crate is one option. Keep keyboard, pointer and drawing code in the clients.

| User intent | Behavior to preserve |
| --- | --- |
| Save a handoff | Reuse message normalization, actor rules and expected revision. Preserve the draft on conflict. Saving alone produces no wake ticket. |
| Wake a role | Use the existing TUI wake path, including trust, execution mode, seat and hop checks. Distinguish a gate card, an enqueued request and an observed run. |
| Answer a permission request | Use the task ID, card ID and actual option value. Reconcile expired or already answered cards across Board and Live. |
| Inspect execution | Reuse [incremental ACP reads and merging](../../crates/orbit-core/src/v5/acp_events.rs). Keep offsets scoped to the task and run. |
| Quote a change | Put the selected path, line range and excerpt into an editable draft. Require an explicit save. |

Both clients use the same `.orbit/` store. The existing
[storage contract](../../crates/orbit-core/src/storage/mod.rs) owns v5 writes.
Preserve v4 compatibility through the existing reader and `CoordBridge`.
The [UI extension contract](../../orbit/PROTOCOL.md) describes a
`coord.py`-only interface for plug-ins. Before implementing the shared module,
clarify how this applies to first-party native clients using the v5 API.
This proposal leaves that contract unchanged.

Manual review works without a daemon. When enabled, the existing `orbitd`
consumes wake requests. The desktop client must neither run a second scheduler
nor start an ACP adapter on its own. Closing a window must leave existing
sessions and daemons alone. Persistent PTY ownership, native transport,
multi-client input arbitration, libghostty-vt and remote access stay with #17.

## Acceptance checks

| Scope | Fixture and expected result |
| --- | --- |
| Reader | Open the same task in TUI and desktop with no daemon. Compare paths and content hashes before and after. No board, trust, session or inbox changes. |
| Layout | At 1160×730 and 1440×930, inspect a bilingual report, copy a paragraph across blocks, scroll a wide table, zoom a figure and return to the same source block. |
| Resource boundaries | Exercise a valid sibling asset, missing image, escaping symlink, remote URL, oversized bitmap and SVG external reference. Only the authorized local asset renders. No outbound requests. |
| Refresh | Change the report while viewing it, then switch tasks during image decoding. Preserve reading position and reject the old result. |
| Build isolation | Run the reader tests separately. Compare the default CLI dependency tree and run existing workspace tests with desktop tooling absent. |
| Later writes | Replay identical TUI and desktop requests on separate fixture copies. Compare revisions, events, cards and inbox effects after normalizing nondeterministic fields. Include stale revisions, concurrent approvals, repeated clicks and an unavailable daemon. |

## Questions for maintainers

1. Is a fixture-only reader useful in parallel with #17, or should the
   experiment wait for the native transport prototype?
2. Should the shared actions live in a small crate or a module of
   `orbit-core`? Which boundary best preserves the existing plug-in contract?
