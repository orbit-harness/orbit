use std::path::Path;
use std::sync::OnceLock;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme, ThemeSet};
use syntect::parsing::SyntaxSet;

struct HighlightAssets {
    syntaxes: SyntaxSet,
    theme: Theme,
}

static ASSETS: OnceLock<HighlightAssets> = OnceLock::new();

fn load_assets() -> &'static HighlightAssets {
    ASSETS.get_or_init(|| {
        let syntaxes = SyntaxSet::load_defaults_newlines();
        let themes = ThemeSet::load_defaults();
        let theme = themes
            .themes
            .get("base16-ocean.dark")
            .or_else(|| themes.themes.values().next())
            .cloned()
            .unwrap_or_default();
        HighlightAssets { syntaxes, theme }
    })
}

/// Returns `true` once `syntect` syntax & theme bundles have been loaded.
pub fn is_ready() -> bool {
    ASSETS.get().is_some()
}

/// Warm up `syntect` assets on a detached background thread so frame 1 paints in `< 10 ms`.
pub fn spawn_background_warmup() {
    if is_ready() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("orbit-syntect-warmup".to_string())
        .spawn(|| {
            let _ = load_assets();
        });
}

/// Highlight `content` if `syntect` is already warm; otherwise return plain lines immediately
/// without blocking the UI thread.
pub fn highlight_lines_if_ready(path_hint: &str, content: &str) -> Vec<Line<'static>> {
    if let Some(assets) = ASSETS.get() {
        highlight_with_assets(assets, path_hint, content)
    } else {
        content.lines().map(|l| Line::raw(l.to_string())).collect()
    }
}

/// Synchronously load `syntect` assets if needed and return highlighted Ratatui lines.
pub fn highlight_lines_sync(path_hint: &str, content: &str) -> Vec<Line<'static>> {
    let assets = load_assets();
    highlight_with_assets(assets, path_hint, content)
}

fn highlight_with_assets(
    assets: &HighlightAssets,
    path_hint: &str,
    content: &str,
) -> Vec<Line<'static>> {
    let ext = Path::new(path_hint)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    let syntax = assets
        .syntaxes
        .find_syntax_by_extension(ext)
        .or_else(|| assets.syntaxes.find_syntax_by_first_line(content))
        .unwrap_or_else(|| assets.syntaxes.find_syntax_plain_text());

    let mut highlighter = HighlightLines::new(syntax, &assets.theme);
    let mut out = Vec::new();
    for raw_line in syntect::util::LinesWithEndings::from(content) {
        let stripped = raw_line.trim_end_matches(['\r', '\n']);
        match highlighter.highlight_line(raw_line, &assets.syntaxes) {
            Ok(ranges) => {
                let spans: Vec<Span<'static>> = ranges
                    .into_iter()
                    .map(|(st, part)| {
                        let clean = part.trim_end_matches(['\r', '\n']);
                        let mut style = Style::default().fg(Color::Rgb(
                            st.foreground.r,
                            st.foreground.g,
                            st.foreground.b,
                        ));
                        if st.font_style.contains(FontStyle::BOLD) {
                            style = style.add_modifier(Modifier::BOLD);
                        }
                        if st.font_style.contains(FontStyle::ITALIC) {
                            style = style.add_modifier(Modifier::ITALIC);
                        }
                        Span::styled(clean.to_string(), style)
                    })
                    .filter(|s| !s.content.is_empty())
                    .collect();
                out.push(Line::from(spans));
            }
            Err(_) => out.push(Line::raw(stripped.to_string())),
        }
    }
    out
}
