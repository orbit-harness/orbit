#!/usr/bin/env python3
"""Stdlib-only MkDocs source/config parity and rendered site verifier for Orbit.

Modes:
  python3 scripts/check_docs_site.py --source-only
  python3 scripts/check_docs_site.py --site-dir site \
      [--changed-files-file changed.txt] [--changed-file docs/guides/skills.md] \
      [--summary-file "$GITHUB_STEP_SUMMARY"]
"""

from __future__ import annotations

import argparse
from html.parser import HTMLParser
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]

SKIP_URL_PREFIXES = (
    "http:",
    "https:",
    "mailto:",
    "data:",
    "javascript:",
    "#",
    "//",
)
IGNORED_HTML_TAGS = frozenset({"script", "style", "code", "pre", "template"})


class _LocalRefParser(HTMLParser):
    """Extract real src/href attributes while ignoring code/pre/script/style blocks."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.refs: list[str] = []
        self._skip_depth = 0

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        t = tag.lower()
        if t == "script":
            if self._skip_depth == 0:
                for k, v in attrs:
                    if k.lower() == "src" and v is not None:
                        self.refs.append(v)
            self._skip_depth += 1
            return
        if t in IGNORED_HTML_TAGS:
            self._skip_depth += 1
            return
        if self._skip_depth > 0:
            return
        for k, v in attrs:
            if k.lower() in ("src", "href") and v is not None:
                self.refs.append(v)

    def handle_startendtag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        t = tag.lower()
        if self._skip_depth > 0:
            return
        if t == "script":
            for k, v in attrs:
                if k.lower() == "src" and v is not None:
                    self.refs.append(v)
            return
        if t in IGNORED_HTML_TAGS:
            return
        for k, v in attrs:
            if k.lower() in ("src", "href") and v is not None:
                self.refs.append(v)

    def handle_endtag(self, tag: str) -> None:
        if tag.lower() in IGNORED_HTML_TAGS and self._skip_depth > 0:
            self._skip_depth -= 1


def parse_mkdocs_text(text: str) -> dict:
    lines = text.splitlines()

    excludes: list[str] = []
    for idx, line in enumerate(lines):
        if re.match(r"^exclude_docs:\s*\|?\s*$", line):
            base_indent = len(line) - len(line.lstrip())
            for sub in lines[idx + 1 :]:
                if not sub.strip():
                    continue
                indent = len(sub) - len(sub.lstrip())
                if indent <= base_indent:
                    break
                prefix = sub.strip()
                if prefix:
                    excludes.append(prefix)
            break

    nav_entries: list[tuple[str, str | None]] = []
    in_nav = False
    for line in lines:
        if re.match(r"^nav:\s*$", line):
            in_nav = True
            continue
        if not in_nav:
            continue
        if line and not line[0].isspace() and not line.startswith(("-", "#")):
            break
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        match = re.match(r"^(?:-\s+)?([^:]+?):\s*(.*)$", stripped)
        if not match:
            continue
        label = match.group(1).strip().strip("'\"")
        rest = match.group(2).strip().strip("'\"")
        nav_entries.append((label, rest if rest.endswith(".md") else None))

    translations: list[str] = []
    idx = 0
    while idx < len(lines):
        match = re.match(r"^(\s*)nav_translations:\s*$", lines[idx])
        if not match:
            idx += 1
            continue
        base_indent = len(match.group(1))
        idx += 1
        while idx < len(lines):
            sub = lines[idx]
            if not sub.strip():
                idx += 1
                continue
            indent = len(sub) - len(sub.lstrip())
            if indent <= base_indent:
                break
            entry = re.match(r"^\s*([^:#]+?):\s*(.+)$", sub)
            if entry:
                translations.append(entry.group(1).strip().strip("'\""))
            idx += 1

    site_url_prefix = ""
    url_match = re.search(r"^site_url:\s*(\S+)", text, re.MULTILINE)
    if url_match:
        raw_url = url_match.group(1).strip().strip("'\"")
        path_match = re.match(r"^https?://[^/]+(/.*)$", raw_url)
        if path_match:
            site_url_prefix = "/" + path_match.group(1).strip("/") + "/"
            if site_url_prefix == "//":
                site_url_prefix = ""

    return {
        "excludes": excludes,
        "site_url_prefix": site_url_prefix,
        "nav_entries": nav_entries,
        "nav_paths": [p for _, p in nav_entries if p],
        "nav_labels": [label for label, _ in nav_entries],
        "translations": translations,
    }


def is_excluded(rel_path: str, excludes: list[str]) -> bool:
    return any(rel_path == prefix.rstrip("/") or rel_path.startswith(prefix) for prefix in excludes)


def en_html_rel(md_rel: str) -> str:
    if md_rel == "index.md":
        return "index.html"
    if md_rel.endswith("/index.md"):
        return md_rel[: -len("index.md")] + "index.html"
    return md_rel[:-3] + "/index.html"


def route_for_html_rel(html_rel: str) -> str:
    if html_rel == "index.html":
        return ""
    if html_rel.endswith("index.html"):
        return html_rel[: -len("index.html")]
    return html_rel


def check_sources(root: Path) -> tuple[dict, list[str]]:
    errors: list[str] = []
    mkdocs_path = root / "mkdocs.yml"
    if not mkdocs_path.is_file():
        return {}, [f"missing {mkdocs_path}"]
    text = mkdocs_path.read_text(encoding="utf-8")
    parsed = parse_mkdocs_text(text)

    # Strict validation block.
    if not re.search(r"^validation:\s*$", text, re.MULTILINE):
        errors.append("mkdocs.yml missing strict 'validation:' block")
    for key in ("omitted_files", "not_found", "anchors"):
        if not re.search(rf"^\s*{key}:\s*warn\s*$", text, re.MULTILINE):
            errors.append(f"mkdocs.yml validation missing '{key}: warn'")

    # Disk <-> nav parity.
    docs_dir = root / "docs"
    if not docs_dir.is_dir():
        errors.append(f"missing docs directory: {docs_dir}")
        return parsed, errors
    excludes = parsed.get("excludes", [])
    disk_md = sorted(
        p.relative_to(docs_dir).as_posix()
        for p in docs_dir.rglob("*.md")
        if not is_excluded(p.relative_to(docs_dir).as_posix(), excludes)
    )
    disk_set = set(disk_md)
    nav_paths = parsed.get("nav_paths", [])
    nav_set = set(nav_paths)

    for rel in disk_md:
        if rel.endswith(".zh.md"):
            continue
        if rel not in nav_set:
            errors.append(f"orphan doc not listed in mkdocs.yml nav: {rel}")

    for nav_rel in nav_paths:
        if not (docs_dir / nav_rel).is_file():
            errors.append(f"nav entry points to missing doc: {nav_rel}")
            continue
        if nav_rel.endswith(".zh.md"):
            errors.append(f"nav should list English doc, not zh file: {nav_rel}")
            continue
        zh_rel = nav_rel[:-3] + ".zh.md"
        if zh_rel not in disk_set or not (docs_dir / zh_rel).is_file():
            errors.append(f"nav page missing zh pair: {zh_rel}")

    for rel in disk_md:
        if not rel.endswith(".zh.md"):
            continue
        en_rel = rel[: -len(".zh.md")] + ".md"
        if en_rel not in disk_set:
            errors.append(f"zh doc missing English pair: {rel}")

    # nav_translations parity.
    labels = parsed.get("nav_labels", [])
    translations = set(parsed.get("translations", []))
    for label in labels:
        if label not in translations:
            errors.append(f"nav label missing nav_translations key: {label}")
    label_set = set(labels)
    for key in parsed.get("translations", []):
        if key not in label_set:
            errors.append(f"stale nav_translations key (not a nav label): {key}")

    # docs.yml trigger parity.
    docs_wf = root / ".github/workflows/docs.yml"
    if not docs_wf.is_file():
        errors.append("missing .github/workflows/docs.yml")
    else:
        wf_text = docs_wf.read_text(encoding="utf-8")
        for required in ("mkdocs.yml", "docs/**", "overrides/**", "docs/requirements.txt"):
            if required not in wf_text:
                errors.append(f"docs.yml trigger paths missing {required!r}")

    # Architecture diagram parity.
    top_img = root / "assets/orbit-arch.jpg"
    docs_img = root / "docs/assets/orbit-arch.jpg"
    if top_img.is_file() and docs_img.is_file():
        if top_img.read_bytes() != docs_img.read_bytes():
            errors.append(
                "assets/orbit-arch.jpg and docs/assets/orbit-arch.jpg diverged"
            )

    return parsed, errors


def collect_html_pages(parsed: dict, site_dir: Path) -> list[tuple[str, Path]]:
    pages: list[tuple[str, Path]] = []
    seen: set[Path] = set()
    for nav_rel in parsed.get("nav_paths", []):
        html_rel = en_html_rel(nav_rel)
        for path in (site_dir / html_rel, site_dir / "zh" / html_rel):
            if path not in seen:
                seen.add(path)
                pages.append((html_rel, path))
    return pages


def check_rendered(site_dir: Path, parsed: dict) -> tuple[list[str], int]:
    errors: list[str] = []
    if not site_dir.is_dir():
        return [f"site directory does not exist: {site_dir}"], 0
    pages = collect_html_pages(parsed, site_dir)
    site_res = site_dir.resolve()
    for html_rel, html_path in pages:
        label = html_path.relative_to(site_dir).as_posix()
        if not html_path.is_file() or html_path.stat().st_size == 0:
            errors.append(f"missing or empty rendered HTML: {label}")
            continue
        html = html_path.read_text(encoding="utf-8", errors="replace")
        if "<article" not in html:
            errors.append(f"rendered HTML missing <article> content: {label}")
        if "orbit-lang-toggle" not in html:
            errors.append(f"rendered HTML missing orbit-lang-toggle: {label}")
        parser = _LocalRefParser()
        parser.feed(html)
        parser.close()
        for raw_val in parser.refs:
            raw = raw_val.strip()
            if not raw:
                continue
            if raw.lower().startswith(SKIP_URL_PREFIXES):
                continue
            target = raw.split("#", 1)[0].split("?", 1)[0]
            if not target:
                continue
            site_prefix = parsed.get("site_url_prefix", "")
            if target.startswith("/"):
                rel_target = target
                if site_prefix and rel_target.startswith(site_prefix):
                    rel_target = rel_target[len(site_prefix) :]
                elif site_prefix and rel_target == site_prefix.rstrip("/"):
                    rel_target = ""
                resolved = (site_dir / rel_target.lstrip("/")).resolve()
            else:
                resolved = (html_path.parent / target).resolve()
            try:
                resolved.relative_to(site_res)
            except ValueError:
                errors.append(f"{label}: local reference escapes site dir: {raw}")
                continue
            if resolved.is_file():
                continue
            if resolved.is_dir() and (resolved / "index.html").is_file():
                continue
            if (resolved / "index.html").is_file():
                continue
            errors.append(f"{label}: broken local reference {raw} -> {resolved}")
    return errors, len(pages)


def check_changed_docs(
    changed: list[str], site_dir: Path, parsed: dict, root: Path
) -> tuple[list[str], list[tuple[str, str]]]:
    errors: list[str] = []
    routes: list[tuple[str, str]] = []
    excludes = parsed.get("excludes", [])
    seen: set[str] = set()
    for raw in changed:
        path = raw.strip()
        if not path or not path.startswith("docs/") or not path.endswith(".md"):
            continue
        rel = path[len("docs/") :]
        if path.startswith("docs/rfcs/") or is_excluded(rel, excludes):
            continue
        if path in seen:
            continue
        seen.add(path)
        if rel.endswith(".zh.md"):
            en_rel = rel[: -len(".zh.md")] + ".md"
            html_rel = en_html_rel(en_rel)
            target = site_dir / "zh" / html_rel
            route = "zh/" + route_for_html_rel(html_rel)
            if not target.is_file():
                errors.append(f"changed zh doc not rendered: {path} (expected {target})")
            else:
                routes.append((path, route))
        else:
            html_rel = en_html_rel(rel)
            target = site_dir / html_rel
            route = route_for_html_rel(html_rel)
            if not target.is_file():
                errors.append(f"changed doc not rendered: {path} (expected {target})")
            else:
                routes.append((path, route))
    return errors, routes


def write_summary(summary_file: Path, page_count: int, routes: list[tuple[str, str]]) -> None:
    lines = [
        "",
        "## MkDocs Verification Summary",
        "",
        f"- Rendered pages verified (EN + ZH): {page_count}",
        "- Source/config parity: OK",
        "",
        "| Changed doc | Rendered route(s) |",
        "| --- | --- |",
    ]
    if routes:
        for path, route in routes:
            lines.append(f"| `{path}` | `{route}` |")
    else:
        lines.append("| (none) | — |")
    lines.append("")
    summary_file.parent.mkdir(parents=True, exist_ok=True)
    with summary_file.open("a", encoding="utf-8") as handle:
        handle.write("\n".join(lines) + "\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify Orbit MkDocs source/config parity and rendered site HTML."
    )
    parser.add_argument("--root", default=str(REPO_ROOT), help="Repository root")
    parser.add_argument(
        "--source-only",
        action="store_true",
        help="Run only source/config/parity checks (no rendered site required)",
    )
    parser.add_argument("--site-dir", help="Rendered MkDocs site directory (e.g. site)")
    parser.add_argument(
        "--changed-files-file",
        help="Newline-delimited list of repo-relative changed files (PR diff)",
    )
    parser.add_argument(
        "--changed-file",
        action="append",
        default=[],
        help="Repo-relative changed file path (repeatable)",
    )
    parser.add_argument(
        "--summary-file",
        help="Optional Markdown file to append a verification summary to",
    )
    args = parser.parse_args(argv)

    root = Path(args.root).resolve()
    parsed, errors = check_sources(root)

    changed: list[str] = list(args.changed_file)
    if args.changed_files_file:
        cf = Path(args.changed_files_file)
        if cf.is_file():
            changed.extend(cf.read_text(encoding="utf-8").splitlines())
        elif args.changed_files_file:
            errors.append(f"changed-files-file not found: {args.changed_files_file}")

    page_count = 0
    routes: list[tuple[str, str]] = []
    if args.site_dir and not args.source_only:
        site_dir = Path(args.site_dir)
        if not site_dir.is_absolute():
            site_dir = (root / site_dir).resolve()
        site_errors, page_count = check_rendered(site_dir, parsed)
        errors.extend(site_errors)
        changed_errors, routes = check_changed_docs(changed, site_dir, parsed, root)
        errors.extend(changed_errors)

    if errors:
        for error in errors:
            print(f"error: {error}", file=sys.stderr)
        return 1

    print(
        f"check_docs_site: OK (source parity verified"
        + (f"; rendered pages={page_count}" if args.site_dir and not args.source_only else "")
        + ")"
    )
    if routes:
        for path, route in routes:
            print(f"  changed doc rendered: {path} -> {route}")
    if args.summary_file:
        write_summary(Path(args.summary_file), page_count, routes)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
