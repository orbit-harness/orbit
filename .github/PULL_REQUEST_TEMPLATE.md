## Summary

<!-- What user-visible or contributor-visible outcome does this change deliver? -->

## Traceability and scope

- [ ] Linked issue / RFC / stage plan (for example `docs/rfcs/0002-orbit-v03-architecture-and-roadmap.md`)
- [ ] Scope matches the approved plan; unrelated paths are untouched
- [ ] Preserve-first behavior and human gates are respected (no silent rule, cleanup, migration, or push changes)
- [ ] No secrets, private paths, or `.orbit/` local state are included
- [ ] Commit stack uses Conventional Commits with DCO `Signed-off-by:` (`git commit -s`) and no internal Stage/Slice/Phase labels

## Verification

- [ ] `PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s tests -v`
- [ ] `git diff --check`
- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `orbit doctor --format text` (or equivalent isolated fixture coverage when `.orbit/` is absent)
- [ ] `mkdocs build --strict` when `docs/`, `mkdocs.yml`, or `overrides/` change
- [ ] `tests/test_assets.py` contracts pass, including word budget and documentation line limits
- [ ] Raw evidence or logs are referenced (never committed under `.orbit/`)

## Risks and follow-ups

<!-- Call out compatibility, migration, security, or deferred work. -->
