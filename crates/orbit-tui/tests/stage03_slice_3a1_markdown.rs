use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use orbit_core::v4::read_global_status;
use orbit_tui::app::{AppEvent, AppState, FocusPane};
use orbit_tui::highlight;
use orbit_tui::markdown;
use orbit_tui::theme::Theme;
use orbit_tui::views;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Modifier;
use ratatui::text::{Line, Text};
use unicode_width::UnicodeWidthStr;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after epoch")
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "orbit-slice3a1-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("create fixture root");
        let root = fs::canonicalize(&root).expect("canonical fixture root");
        Self { root }
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent");
        }
        fs::write(path, content).expect("write fixture file");
    }

    fn init_task(&self, md: &str) {
        self.write(
            "ORBIT.md",
            "# ORBIT\n\n## Active task index\n\n| Added | Task ID | Purpose | State board |\n|---|---|---|---|\n",
        );
        self.write(
            ".orbit/shared/README.md",
            "# Shared coordination\n\n<!-- orbit:claims:start -->\n| Claim | Task | Session | Resources | Since | Job |\n|---|---|---|---|---|---|\n<!-- orbit:claims:end -->\n",
        );
        self.write(".orbit/tasks/README.md", "# Task workspaces\n");
        self.write(".orbit/tasks/md_task/state.md", md);
    }

    fn app(&self, width: u16, height: u16) -> AppState {
        let status = read_global_status(&self.root, true, false).expect("read status");
        AppState::new(
            self.root.clone(),
            status,
            Some("md_task".to_string()),
            false,
            false,
            (width, height),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn key(code: KeyCode) -> AppEvent {
    AppEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn render_screen(state: &AppState, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test backend");
    terminal
        .draw(|frame| views::render(state, frame))
        .expect("draw");
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..height {
        for x in 0..width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn line_text(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

fn text_lines(text: &Text<'_>) -> Vec<String> {
    text.lines.iter().map(line_text).collect()
}

fn find_span_style(text: &Text<'_>, needle: &str) -> ratatui::style::Style {
    for line in &text.lines {
        for span in &line.spans {
            if span.content.contains(needle) {
                return span.style;
            }
        }
    }
    panic!("span containing {needle:?} not found in {text:?}");
}

#[test]
fn table_renders_inline_styles_alignment_and_box_borders() {
    let md = "\
| Left | Center | Right |
|:---|:---:|---:|
| **bold** *ital* `code` ~~strike~~ | b | c |
| longleft | mid | longright |
";
    let theme = Theme::dark();
    let text = markdown::render_markdown_cached(md, 100, true, &theme, false, false);
    let lines = text_lines(&text);
    assert!(lines.iter().any(|l| l.starts_with('┌') && l.contains('┬')));
    assert!(lines.iter().any(|l| l.starts_with('├') && l.contains('┼')));
    assert!(lines.iter().any(|l| l.starts_with('└') && l.contains('┴')));

    let bold = find_span_style(&text, "bold");
    assert!(bold.add_modifier.contains(Modifier::BOLD));
    let ital = find_span_style(&text, "ital");
    assert!(ital.add_modifier.contains(Modifier::ITALIC));
    let code = find_span_style(&text, "code");
    assert_eq!(code.fg, Some(theme.code_fg));
    assert_eq!(code.bg, Some(theme.code_bg));
    let strike = find_span_style(&text, "strike");
    assert!(strike.add_modifier.contains(Modifier::CROSSED_OUT));

    // Check alignment using the non-formatted row: col0 left, col1 center, col2 right.
    let row = lines
        .iter()
        .find(|l| l.contains("longleft"))
        .expect("body row present");
    let cells: Vec<&str> = row.split('│').collect();
    assert_eq!(cells[1].trim(), "longleft");
    assert_eq!(cells[1].find("longleft"), Some(1));
    assert_eq!(cells[2].trim(), "mid");
    assert_eq!(
        cells[2].find("mid"),
        Some(2),
        "center aligned in width 6 (header Center): {row:?}"
    );
    assert_eq!(cells[3].trim(), "longright");
    assert_eq!(cells[3].find("longright"), Some(1));

    let short = lines
        .iter()
        .find(|l| l.contains("strike"))
        .expect("inline-styled body row present");
    let short_cells: Vec<&str> = short.split('│').collect();
    assert_eq!(short_cells[2].trim(), "b");
    assert_eq!(
        short_cells[2].find('b'),
        Some(3),
        "center aligned in width 6: {short:?}"
    );
    assert_eq!(short_cells[3].trim(), "c");
    assert_eq!(
        short_cells[3].find('c'),
        Some(9),
        "right aligned in width 9: {short:?}"
    );
}

#[test]
fn narrow_table_wraps_styled_cells_and_wide_table_keeps_natural_width() {
    let md = "\
| Name | Description |
|---|---|
| alpha | one two three four five six |
";
    let theme = Theme::dark();
    let narrow = markdown::render_markdown_cached(md, 24, true, &theme, false, false);
    let narrow_lines = text_lines(&narrow);
    for line in narrow_lines.iter().filter(|l| {
        l.contains('│') || l.starts_with('┌') || l.starts_with('├') || l.starts_with('└')
    }) {
        assert!(
            UnicodeWidthStr::width(line.as_str()) <= 24,
            "wrapped table line exceeds viewport: width={} line={line:?}",
            UnicodeWidthStr::width(line.as_str())
        );
    }
    let joined = narrow_lines.join("\n");
    assert!(joined.contains("alpha"));
    assert!(joined.contains("one"));
    assert!(joined.contains("six"));
    assert!(narrow_lines.iter().filter(|l| l.contains('│')).count() > 3);

    let wide = markdown::render_markdown_cached(md, 120, false, &theme, false, false);
    let wide_lines = text_lines(&wide);
    assert!(
        wide_lines
            .iter()
            .any(|l| l.contains("one two three four five six")),
        "non-wrapped natural layout must keep full cell on one line: {wide_lines:?}"
    );
    let table_width = UnicodeWidthStr::width(
        wide_lines
            .iter()
            .find(|l| l.starts_with('┌'))
            .expect("top border")
            .as_str(),
    );
    assert!(table_width > 24);
}

#[test]
fn cjk_and_emoji_columns_have_consistent_border_widths() {
    let md = "\
| 名前 | Emoji |
|---|---|
| 你好世界 | 😀🚀 |
| ab | c |
";
    let theme = Theme::dark();
    let text = markdown::render_markdown_cached(md, 80, true, &theme, false, false);
    let lines = text_lines(&text);
    let table_lines: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with(['┌', '│', '├', '└']))
        .collect();
    assert!(table_lines.len() >= 5, "table lines: {lines:?}");
    let expected = UnicodeWidthStr::width(table_lines[0].as_str());
    for line in &table_lines {
        assert_eq!(
            UnicodeWidthStr::width(line.as_str()),
            expected,
            "misaligned CJK/emoji table line: {line:?}"
        );
    }
    let joined = lines.join("\n");
    assert!(joined.contains("你好世界"));
    assert!(joined.contains("😀🚀"));
}

#[test]
fn ascii_mode_uses_plus_minus_pipe_table_and_code_headers() {
    let md = "\
| A | B |
|---|---|
| 1 | 2 |

```rust
let x = 1;
```
";
    let theme = Theme::dark();
    let text = markdown::render_markdown_cached(md, 60, true, &theme, true, false);
    let lines = text_lines(&text);
    let joined = lines.join("\n");
    assert!(joined.contains("+---") || joined.contains("+-"), "{joined}");
    assert!(joined.contains('|'), "{joined}");
    assert!(joined.contains("-- rust --"), "{joined}");
    assert!(!joined.contains('┌'), "{joined}");
    assert!(!joined.contains('│'), "{joined}");
    assert!(!joined.contains('─'), "{joined}");
}

#[test]
fn board_snapshot_and_horizontal_scroll_without_conflicting_keys() {
    let fx = Fixture::new("scroll");
    let md = "\
# Task: md_task

| First Column | Second Column | Third Column |
|---|---|---|
| alpha one | beta two | gamma three |
| delta four | epsilon five | zeta six |

```rust
let answer = 42;
```
";
    fx.init_task(md);
    let mut state = fx.app(56, 26);
    state.focus = FocusPane::Main;

    let wrapped_screen = render_screen(&state, 56, 26);
    assert!(wrapped_screen.contains("Board"), "{wrapped_screen}");
    assert!(wrapped_screen.contains("First"), "{wrapped_screen}");
    assert!(wrapped_screen.contains("── rust ──"), "{wrapped_screen}");
    assert!(
        wrapped_screen.contains("let answer = 42;"),
        "{wrapped_screen}"
    );

    // Toggle wrap OFF -> natural table width and horizontal scroll enabled.
    assert!(state.reduce(key(KeyCode::Char('w'))).is_empty());
    assert!(!state.wrap_lines);
    assert_eq!(state.main_h_scroll, 0);
    let natural_screen = render_screen(&state, 56, 26);
    assert!(
        natural_screen.contains("First") && natural_screen.contains("│"),
        "natural table snapshot: {natural_screen}"
    );

    assert!(state.reduce(key(KeyCode::Right)).is_empty());
    assert_eq!(state.main_h_scroll, 4);
    assert!(state.reduce(key(KeyCode::Char('L'))).is_empty());
    assert_eq!(state.main_h_scroll, 12);
    assert!(state.reduce(key(KeyCode::Left)).is_empty());
    assert_eq!(state.main_h_scroll, 8);
    assert!(state.reduce(key(KeyCode::Char('H'))).is_empty());
    assert_eq!(state.main_h_scroll, 0);

    // Lowercase `h` must still open Handoff, and lowercase `l` toggles Logs only.
    assert!(state.reduce(key(KeyCode::Char('l'))).is_empty());
    assert!(state.logs.visible);
    assert!(state.reduce(key(KeyCode::Char('l'))).is_empty());
    assert!(!state.logs.visible);
    assert!(state.modal.is_none());
    assert!(state.reduce(key(KeyCode::Char('h'))).is_empty());
    assert!(state.modal.is_some(), "h remains Handoff shortcut");
    assert_eq!(state.main_h_scroll, 0);
}

#[test]
fn syntect_fenced_code_block_highlights_and_falls_back_cleanly() {
    let md = "\
```rust
fn main() {
    let answer = 42;
}
```
";
    let theme = Theme::dark();

    // Cold/not-ready path uses theme.success + theme.code_bg fallback.
    let cold = markdown::render_markdown_cached(md, 80, true, &theme, false, false);
    let cold_lines = text_lines(&cold);
    assert!(cold_lines.iter().any(|l| l.contains("── rust ──")));
    let cold_span = find_span_style(&cold, "let");
    assert_eq!(cold_span.fg, Some(theme.success));
    assert_eq!(cold_span.bg, Some(theme.code_bg));

    // Warm syntect path resolves `.rs` and styles code while keeping code_bg.
    let _ = highlight::highlight_lines_sync("warm.rs", "fn main() {}\n");
    let text = markdown::render_markdown_cached(md, 80, true, &theme, false, true);
    let lines = text_lines(&text);
    assert!(lines.iter().any(|l| l.contains("── rust ──")));
    assert!(lines.iter().any(|l| l.contains("fn main()")));
    let code_span = find_span_style(&text, "fn");
    assert_eq!(code_span.bg, Some(theme.code_bg));
    assert!(code_span.fg.is_some());

    // Empty language still gets a clean header and fallback styling.
    let plain =
        markdown::render_markdown_cached("```\nplain text\n```\n", 80, true, &theme, false, true);
    let plain_lines = text_lines(&plain);
    assert!(plain_lines.iter().any(|l| l.contains("── text ──")));
    let plain_span = find_span_style(&plain, "plain");
    assert_eq!(plain_span.bg, Some(theme.code_bg));
}
