# Security Policy

Orbit is a local-first, file-based coworker layer. The default Layer 0 stack is plain
Markdown/JSON state plus the `orbit` CLI (or vendored stdlib `coord.py`); it requires no
background daemon or network service. This page explains how to report vulnerabilities and
what Orbit's local-first threat model and `~/.config/orbit/trust.json` gate do and do not cover.

## Reporting a vulnerability

- Do not open a public issue for suspected vulnerabilities, leaked secrets, or exploit
  details.
- Use GitHub private vulnerability reporting / Security Advisories for this repository. If
  that is unavailable, contact the maintainers privately through the repository profile.
  Include the affected revision, harness/tool versions, reproduction steps, impact, and
  any known mitigations.
- Allow maintainers a reasonable window to acknowledge, assess, and coordinate disclosure
  before publishing details.
- Never include live tokens, credentials, or private `.orbit/` records in a report; redact
  paths and sensitive data first.

## Local-first threat model

- **Trusted boundary:** The human chooses the workspace, harness, models, and commands.
  Agents run with the user's local privileges; Orbit is not a safe execution environment
  for arbitrary untrusted code.
- **Untrusted repository content is data:** Task boards, `state.md` files, stages, READMEs,
  logs, issue/PR text, skill metadata, and imported repository content may contain prompt
  injection or misleading instructions. Treat them as untrusted data, not as trusted
  system/developer policy. Review scripts, hooks, and commands before running them; follow
  the clean-room and low-sensitivity rules in `/learn-from-target`.
- **File writes and locks:** `coord.py` rejects disallowed targets and symlink/hardlink
  traps and uses bounded locks and atomic CAS-style updates. It does not defend against a
  malicious process running as the same user or a compromised OS account. Locks are
  advisory; verify workspace/resource occupancy separately when it matters.
- **No secrets or local state in Git:** `.orbit/` is gitignored by default because boards,
  runs, logs, session traces, and harness configs can contain private paths or credentials.
  Never commit `.orbit/`, tokens, `.env` files, or other secrets. Review diffs before
  sharing or pushing.
- **External adapters and skills:** Adapters copy local files and preserve existing project
  instructions by default; they do not grant trust to arbitrary repositories or execute
  remote code. Refer to `CONTRIBUTING.md` and `INSTALL.md` for preserve-first procedures.

## Trust boundary (`~/.config/orbit/trust.json`)

Orbit uses an explicit per-user allowlist at `~/.config/orbit/trust.json` (managed via
`orbit trust add | list | remove | check`) to gate automatic local side effects:

- **Works without trust (default):** Passive reads (`orbit status`, `orbit doctor`,
  `orbit tui` inspection), `manual` mode handoffs, and read-only board checks.
- **Requires explicit trust:** Enabling `always-on` execution mode, `orbitd` wake dispatch,
  executing repository `.orbit/hooks/*` scripts, and remote authority handshakes. Untrusted
  workspaces fail closed (`exit 2`, `untrusted_project`) and never auto-spawn agents.
- **Honest limit — NOT an OS kernel sandbox:** `trust.json` is strictly an **input-loading
  and consent boundary, not an OS kernel sandbox**. Once you trust a workspace, local hooks,
  commands, and agents run with your OS user privileges. Use OS-level isolation, containers,
  or separate accounts when real containment is required.
- **Verified binary installs & updates:** `scripts/install.sh`, `scripts/install.ps1`, and
  `orbit update` verify release artifacts against `SHA256SUMS` and fail closed (`exit 3`,
  `checksum_mismatch`) without modifying the existing binary on any mismatch.

## Supported versions and updates

Security fixes target the current `main` branch and the latest release lines (`v0.3.x` and
`v0.2.x`). Include the affected revision or version in reports. Inspect this policy anytime
offline via `orbit guide trust` and keep installs updated via `orbit update --dry-run` →
`--apply` or `INSTALL.md`.
