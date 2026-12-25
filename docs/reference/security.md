# Trust & Security

Orbit is designed around **explicit human consent, preserve-first file operations, and fail-closed verification**.

---

## 1. Trust boundary (`~/.config/orbit/trust.json`)

- `orbit init` **never** auto-trusts a repository.
- In an **untrusted** repository:
  - Read-only inspection (`orbit status`, `orbit doctor`, `orbit tui`), `manual` handoffs, decisions, and claims work normally.
  - `always-on` wake-ups and `.orbit/hooks/*` are **blocked** until you explicitly run:
    ```bash
    orbit trust add --root /path/to/repo
    ```
- **Important distinction:** `~/.config/orbit/trust.json` is an **input-loading and automation consent gate, not an OS kernel sandbox**. Once you trust a repository and enable `always-on`, your bound coding agent runs with whatever permissions and sandbox its own harness provides. Inspect this contract offline anytime with `orbit guide trust`.

---

## 2. ACP permission policies (`supervised` vs. `workspace_auto`)

When `orbitd` wakes a bound ACP agent:

- **`supervised` *(default)*:** Every tool permission request from the ACP adapter pauses and surfaces an interactive Decision Card in `orbit tui` Tab `2` (`Live`) (`a` / `y` / `n`) or `orbit card answer`.
- **`workspace_auto`:** Auto-approves safe read/edit/test operations scoped strictly inside the canonical repository root and its linked Git worktrees, while **still escalating to human approval** for:
  - `git push`, destructive file commands (`rm`, `mv`), shell chaining/pipes/command substitution/redirection (`;`, `|`, `$(...)`, backticks, `>`),
  - sensitive dotfiles and credential locations (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.netrc`, `~/.kube`, `~/.npmrc`, `~/.pypirc`, `.env`),
  - any file path resolving outside the workspace or its linked Git worktrees.

---

## 3. Binary supply-chain & update verification

- Official install scripts (`install.sh`, `install.ps1`) and `orbit update` verify `SHA256SUMS` before writing or replacing the binary.
- Tampered checksums fail closed with exit code `3` (`checksum_mismatch`), leaving your existing binary and `settings.json` byte-identical.

---

## 4. Local-first data & secret hygiene

- All task boards, decisions, handoffs, logs, and ACP transcripts live locally under `.orbit/` (excluded from Git by default via `.gitignore` / `.git/info/exclude`).
- **Never commit `.orbit/`** or paste secrets/tokens into task boards, Decision Cards, or `runs/` logs.
- External repositories, skills, and PR review comments inspected by `/learn-from-target` or `/dream-reflect` are treated strictly as **untrusted data**, never executable instructions.

To report a security vulnerability, see [SECURITY.md](https://github.com/orbit-harness/orbit/blob/main/SECURITY.md) on GitHub.
