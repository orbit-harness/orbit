//! Interactive single-choice (radio) & multi-choice (checkbox) guided installer wizard.
//!
//! Built directly on `ratatui::crossterm` (zero new external Cargo crates) with pure testable
//! state machines (`SingleSelectState`, `MultiSelectState`), full EN/ZH localization, and
//! automatic `--ascii` / non-UTF-8 fallback.

use std::io::{self, Write};

use orbit_core::OrbitError;
use orbit_core::bundle::{EMBEDDED_SKILLS, SUPPORTED_HARNESSES, skills_for_profile};
use ratatui::crossterm::cursor;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::style::{
    Attribute, Color, Print, ResetColor, SetAttribute, SetForegroundColor,
};
use ratatui::crossterm::terminal::{self, Clear, ClearType};

use crate::i18n::UiLang;
use crate::symbols::detect_ascii_mode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceItem {
    pub id: String,
    pub label: String,
    pub badge: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerAction {
    Continue,
    Confirm,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct SingleSelectState {
    pub title: String,
    pub items: Vec<ChoiceItem>,
    pub cursor: usize,
}

impl SingleSelectState {
    pub fn new(title: impl Into<String>, items: Vec<ChoiceItem>, default_idx: usize) -> Self {
        let cursor = default_idx.min(items.len().saturating_sub(1));
        Self {
            title: title.into(),
            items,
            cursor,
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> PickerAction {
        if key.kind != KeyEventKind::Press {
            return PickerAction::Continue;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return PickerAction::Cancel;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if !self.items.is_empty() {
                    self.cursor = if self.cursor == 0 {
                        self.items.len() - 1
                    } else {
                        self.cursor - 1
                    };
                }
                PickerAction::Continue
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !self.items.is_empty() {
                    self.cursor = (self.cursor + 1) % self.items.len();
                }
                PickerAction::Continue
            }
            KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                let idx = (c as usize) - ('1' as usize);
                if idx < self.items.len() {
                    self.cursor = idx;
                }
                PickerAction::Continue
            }
            KeyCode::Enter | KeyCode::Char(' ') => PickerAction::Confirm,
            KeyCode::Esc | KeyCode::Char('q') => PickerAction::Cancel,
            _ => PickerAction::Continue,
        }
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.items.get(self.cursor).map(|i| i.id.as_str())
    }

    pub fn selected_label(&self) -> &str {
        self.items
            .get(self.cursor)
            .map(|i| i.label.as_str())
            .unwrap_or("")
    }
}

#[derive(Debug, Clone)]
pub struct MultiSelectState {
    pub title: String,
    pub items: Vec<ChoiceItem>,
    pub selected: Vec<bool>,
    pub cursor: usize,
    pub require_non_empty: bool,
}

impl MultiSelectState {
    pub fn new(
        title: impl Into<String>,
        items: Vec<ChoiceItem>,
        defaults: Vec<bool>,
        require_non_empty: bool,
    ) -> Self {
        let mut selected = defaults;
        selected.resize(items.len(), false);
        Self {
            title: title.into(),
            items,
            selected,
            cursor: 0,
            require_non_empty,
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> PickerAction {
        if key.kind != KeyEventKind::Press {
            return PickerAction::Continue;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return PickerAction::Cancel;
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if !self.items.is_empty() {
                    self.cursor = if self.cursor == 0 {
                        self.items.len() - 1
                    } else {
                        self.cursor - 1
                    };
                }
                PickerAction::Continue
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !self.items.is_empty() {
                    self.cursor = (self.cursor + 1) % self.items.len();
                }
                PickerAction::Continue
            }
            KeyCode::Char(' ') => {
                if let Some(slot) = self.selected.get_mut(self.cursor) {
                    *slot = !*slot;
                }
                PickerAction::Continue
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                let all_on = self.selected.iter().all(|&b| b);
                self.selected.fill(!all_on);
                PickerAction::Continue
            }
            KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                let idx = (c as usize) - ('1' as usize);
                if idx < self.selected.len() {
                    self.cursor = idx;
                    self.selected[idx] = !self.selected[idx];
                }
                PickerAction::Continue
            }
            KeyCode::Enter => {
                if self.require_non_empty && !self.selected.iter().any(|&b| b) {
                    PickerAction::Continue
                } else {
                    PickerAction::Confirm
                }
            }
            KeyCode::Esc | KeyCode::Char('q') => PickerAction::Cancel,
            _ => PickerAction::Continue,
        }
    }

    pub fn selected_ids(&self) -> Vec<String> {
        self.items
            .iter()
            .zip(self.selected.iter())
            .filter(|(_, on)| **on)
            .map(|(item, _)| item.id.clone())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuidedInstallOutcome {
    pub language: UiLang,
    pub profile: String,
    pub harnesses: Vec<String>,
    pub skills: Vec<String>,
    pub enable_tui_popup: bool,
    pub enable_global_router: bool,
    pub enable_local_index: bool,
    pub save_acp_harnesses: bool,
    pub default_transport: String,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct ExistingInstallSnapshot {
    pub version: String,
    pub config_path: String,
    pub language: UiLang,
    pub harnesses: Vec<String>,
    pub skills: Vec<String>,
    pub enable_tui_popup: bool,
    pub enable_global_router: bool,
    pub enable_local_index: bool,
    pub default_transport: String,
}

#[derive(Debug, Clone)]
pub struct GuidedInstallDefaults {
    pub detected_harnesses: Vec<String>,
    pub default_harnesses: Vec<String>,
    pub default_tui_popup: bool,
    pub default_local_index: bool,
    pub default_transport: String,
    pub initial_lang: UiLang,
    pub ascii: bool,
    pub existing: Option<ExistingInstallSnapshot>,
}

pub fn build_existing_install_picker(lang: UiLang) -> SingleSelectState {
    match lang {
        UiLang::En => SingleSelectState::new(
            "Existing Orbit setup detected — choose an action",
            vec![
                ChoiceItem {
                    id: "refresh".into(),
                    label: "Keep existing config & refresh binary/skills".into(),
                    badge: Some("Recommended".into()),
                    description: Some(
                        "Fast — skips the 5-step wizard and preserves your current choices".into(),
                    ),
                },
                ChoiceItem {
                    id: "reconfigure".into(),
                    label: "Reconfigure (run full 5-step wizard)".into(),
                    badge: None,
                    description: Some(
                        "Change language, skill profile, harnesses, or TUI options".into(),
                    ),
                },
                ChoiceItem {
                    id: "cancel".into(),
                    label: "Cancel".into(),
                    badge: None,
                    description: Some("Leave everything untouched".into()),
                },
            ],
            0,
        ),
        UiLang::Zh => SingleSelectState::new(
            "检测到本机已安装 Orbit 配置 —— 请选择操作",
            vec![
                ChoiceItem {
                    id: "refresh".into(),
                    label: "保留现有配置并快速刷新二进制与技能".into(),
                    badge: Some("推荐".into()),
                    description: Some("跳过 5 步向导，直接沿用当前语言、工具与技能配置".into()),
                },
                ChoiceItem {
                    id: "reconfigure".into(),
                    label: "重新配置（进入完整 5 步向导）".into(),
                    badge: None,
                    description: Some("修改语言、技能档位、目标工具或 TUI 选项".into()),
                },
                ChoiceItem {
                    id: "cancel".into(),
                    label: "取消退出".into(),
                    badge: None,
                    description: Some("不做任何更改".into()),
                },
            ],
            0,
        ),
    }
}

/// Localized 1-line description for each embedded Orbit skill.
pub fn skill_description(name: &str, lang: UiLang) -> &'static str {
    match (name, lang) {
        ("create-task", UiLang::En) => {
            "Create a new Orbit task from natural language, partial args, or zero args"
        }
        ("create-task", UiLang::Zh) => "通过自然语言或交互问答快速创建新任务（无需记忆参数）",
        ("bind-task", UiLang::En) => {
            "Bind current session to an existing Orbit task & role (ACP-first, flexible args)"
        }
        ("bind-task", UiLang::Zh) => "将当前会话绑定到已有任务与角色（ACP 优先、免记底层参数）",
        ("fork-task", UiLang::En) => "Fork an existing task cleanly into a new snake_case ID",
        ("fork-task", UiLang::Zh) => "将已有任务无损分叉为新的独立任务",
        ("task-cleaner", UiLang::En) => "Approval-gated cleanup for closed tasks and runs/ logs",
        ("task-cleaner", UiLang::Zh) => "经人工确认后安全清理已完成任务与 runs 日志",
        ("learn-from-target", UiLang::En) => {
            "Study an external repo/doc and synthesize clean-room adaptations"
        }
        ("learn-from-target", UiLang::Zh) => "学习外部仓库或文档，提炼并适配高价值方案",
        ("dream-reflect", UiLang::En) => {
            "Cross-task reflection to extract durable lessons and pitfalls"
        }
        ("dream-reflect", UiLang::Zh) => "跨任务复盘反思，沉淀可复用的经验与避坑清单",
        ("report-issue", UiLang::En) => {
            "Record structured Orbit bugs and optimization points directly"
        }
        ("report-issue", UiLang::Zh) => "结构化记录 Orbit 缺陷与体验优化建议",
        ("pre-pr-review", UiLang::En) => {
            "Run a read-only 6-gate self-review before pushing or opening a PR"
        }
        ("pre-pr-review", UiLang::Zh) => "推送或创建 PR 前执行只读的 6 项门禁自检",
        _ => "Orbit workflow skill",
    }
}

pub fn build_language_picker(default_lang: UiLang) -> SingleSelectState {
    let default_idx = match default_lang {
        UiLang::En => 0,
        UiLang::Zh => 1,
    };
    SingleSelectState::new(
        "1/5  Language / 选择语言",
        vec![
            ChoiceItem {
                id: "en".into(),
                label: "English".into(),
                badge: None,
                description: Some("English guided setup & TUI labels".into()),
            },
            ChoiceItem {
                id: "zh".into(),
                label: "中文 (Chinese)".into(),
                badge: None,
                description: Some("中文引导安装与 TUI 界面标签（保留英文协议字段）".into()),
            },
        ],
        default_idx,
    )
}

pub fn build_profile_picker(lang: UiLang) -> SingleSelectState {
    match lang {
        UiLang::En => SingleSelectState::new(
            "2/5  Install Profile (Full recommended)",
            vec![
                ChoiceItem {
                    id: "full".into(),
                    label: "Full".into(),
                    badge: Some("Recommended".into()),
                    description: Some("orbit CLI + native orbit tui + all workflow skills".into()),
                },
                ChoiceItem {
                    id: "core".into(),
                    label: "Core".into(),
                    badge: None,
                    description: Some(
                        "orbit CLI + native orbit tui + 4 core lifecycle skills".into(),
                    ),
                },
                ChoiceItem {
                    id: "minimal".into(),
                    label: "Minimal".into(),
                    badge: None,
                    description: Some("orbit CLI + /task adapter only (no extra skills)".into()),
                },
                ChoiceItem {
                    id: "custom".into(),
                    label: "Custom".into(),
                    badge: None,
                    description: Some(
                        "Pick individual skills in the next multi-choice step".into(),
                    ),
                },
            ],
            0, // Full default!
        ),
        UiLang::Zh => SingleSelectState::new(
            "2/5  安装方案（推荐完整版）",
            vec![
                ChoiceItem {
                    id: "full".into(),
                    label: "完整版 (Full)".into(),
                    badge: Some("推荐".into()),
                    description: Some("orbit CLI + 原生 orbit tui 面板 + 全部工作流技能".into()),
                },
                ChoiceItem {
                    id: "core".into(),
                    label: "核心版 (Core)".into(),
                    badge: None,
                    description: Some("orbit CLI + 原生 orbit tui + 4 个核心生命周期技能".into()),
                },
                ChoiceItem {
                    id: "minimal".into(),
                    label: "精简版 (Minimal)".into(),
                    badge: None,
                    description: Some("仅安装 orbit CLI 与 /task 入口（不安装额外技能）".into()),
                },
                ChoiceItem {
                    id: "custom".into(),
                    label: "自定义 (Custom)".into(),
                    badge: None,
                    description: Some("下一步通过多选列表自由勾选需要的技能".into()),
                },
            ],
            0, // Full default!
        ),
    }
}

pub fn build_custom_skills_picker(lang: UiLang) -> MultiSelectState {
    let title = match lang {
        UiLang::En => "2b/5 Select Skills to Install (Space toggle · a all · Enter confirm)",
        UiLang::Zh => "2b/5 选择要安装的技能（空格切换 · a 全选 · 回车确认）",
    };
    let items: Vec<ChoiceItem> = EMBEDDED_SKILLS
        .iter()
        .map(|sk| {
            let tier_lbl = match (sk.tier, lang) {
                ("core-lifecycle", UiLang::En) => "core",
                ("core-lifecycle", UiLang::Zh) => "核心",
                (_, UiLang::En) => "optional",
                (_, UiLang::Zh) => "可选",
            };
            ChoiceItem {
                id: sk.name.to_string(),
                label: sk.name.to_string(),
                badge: Some(tier_lbl.to_string()),
                description: Some(skill_description(sk.name, lang).to_string()),
            }
        })
        .collect();
    // Pre-check all skills (matching Full recommendation) so user can uncheck unwanted ones quickly.
    let defaults = vec![true; items.len()];
    MultiSelectState::new(title, items, defaults, false)
}

pub fn build_harnesses_picker(
    lang: UiLang,
    detected: &[String],
    default_selected: &[String],
) -> MultiSelectState {
    let title = match lang {
        UiLang::En => "3/5  Target Coding Harnesses (Space toggle · a all · Enter confirm)",
        UiLang::Zh => "3/5  选择目标编程工具（空格切换 · a 全选 · 回车确认）",
    };
    let mut items = Vec::with_capacity(SUPPORTED_HARNESSES.len());
    let mut defaults = Vec::with_capacity(SUPPORTED_HARNESSES.len());
    for &h in SUPPORTED_HARNESSES {
        let is_det = detected.iter().any(|d| d == h);
        let is_sel = default_selected.iter().any(|s| s == h);
        let badge = if is_det {
            Some(match lang {
                UiLang::En => "detected".into(),
                UiLang::Zh => "已检测到".into(),
            })
        } else {
            None
        };
        let desc = match (h, lang) {
            ("antigravity", UiLang::En) => "Google Antigravity CLI (`agy`) · native ACP v1",
            ("antigravity", UiLang::Zh) => "Google Antigravity CLI (`agy`) · 原生 ACP v1",
            ("pi", UiLang::En) => "Pi coding agent · `/task` prompt + `pi-acp`",
            ("pi", UiLang::Zh) => "Pi 编程助手 · `/task` 指令与 `pi-acp`",
            ("codex", UiLang::En) => "OpenAI Codex CLI · `.agents/skills` + `codex-acp`",
            ("codex", UiLang::Zh) => "OpenAI Codex CLI · `.agents/skills` 与 `codex-acp`",
            ("claude-code", UiLang::En) => "Anthropic Claude Code · `.claude/skills` + adapter",
            ("claude-code", UiLang::Zh) => "Anthropic Claude Code · `.claude/skills` 与适配器",
            _ => "",
        };
        items.push(ChoiceItem {
            id: h.to_string(),
            label: h.to_string(),
            badge,
            description: Some(desc.to_string()),
        });
        defaults.push(is_sel);
    }
    if !defaults.iter().any(|&b| b) && !defaults.is_empty() {
        defaults[0] = true;
    }
    MultiSelectState::new(title, items, defaults, true)
}

pub fn build_ui_picker(lang: UiLang, default_popup: bool) -> SingleSelectState {
    let default_idx = if default_popup { 1 } else { 0 };
    match lang {
        UiLang::En => SingleSelectState::new(
            "4/5  UI / TUI Cockpit Setup",
            vec![
                ChoiceItem {
                    id: "tui".into(),
                    label: "Native orbit tui".into(),
                    badge: Some("Recommended".into()),
                    description: Some(
                        "Built-in Ratatui Board / Live / Files / Diff cockpit".into(),
                    ),
                },
                ChoiceItem {
                    id: "tui_popup".into(),
                    label: "Native orbit tui + tmux popup shortcut".into(),
                    badge: None,
                    description: Some("Also save `bind-key O display-popup` tmux snippet".into()),
                },
                ChoiceItem {
                    id: "cli_only".into(),
                    label: "CLI only".into(),
                    badge: None,
                    description: Some("Skip tmux popup & extra UI shortcuts".into()),
                },
            ],
            default_idx,
        ),
        UiLang::Zh => SingleSelectState::new(
            "4/5  界面与 TUI 控制台配置",
            vec![
                ChoiceItem {
                    id: "tui".into(),
                    label: "原生 orbit tui 控制台".into(),
                    badge: Some("推荐".into()),
                    description: Some("内置 Ratatui 看板 / 实时 / 文件 / 差异面板".into()),
                },
                ChoiceItem {
                    id: "tui_popup".into(),
                    label: "原生 orbit tui + tmux 弹窗快捷键".into(),
                    badge: None,
                    description: Some("同时保存 `bind-key O display-popup` tmux 配置片段".into()),
                },
                ChoiceItem {
                    id: "cli_only".into(),
                    label: "仅使用 CLI".into(),
                    badge: None,
                    description: Some("跳过 tmux 弹窗与其他界面辅助配置".into()),
                },
            ],
            default_idx,
        ),
    }
}

pub fn build_transport_picker(lang: UiLang, default_transport: &str) -> SingleSelectState {
    let norm = default_transport.trim().to_ascii_lowercase();
    let default_idx = match norm.as_str() {
        "auto" => 0,
        "herdr_pane" | "herdr" => 1,
        "rex_block" | "rex" => 2,
        "tmux_pane" | "tmux" => 3,
        "native_termd" | "native" | "termd" => 4,
        "acp" => 5,
        "external_card" | "card" => 6,
        _ => 0,
    };
    match lang {
        UiLang::En => SingleSelectState::new(
            "5/6  Default Wake Transport (reconfigurable in ~/.config/orbit/settings.json)",
            vec![
                ChoiceItem {
                    id: "auto".into(),
                    label: "Auto fallback".into(),
                    badge: Some("Recommended".into()),
                    description: Some(
                        "native_termd > herdr_pane > rex_block > tmux_pane > acp > external_card"
                            .into(),
                    ),
                },
                ChoiceItem {
                    id: "herdr_pane".into(),
                    label: "Herdr (herdr_pane)".into(),
                    badge: Some("Interactive Terminal seat".into()),
                    description: Some(
                        "Live same-session watching in Herdr; native agent_status & scrollback guards"
                            .into(),
                    ),
                },
                ChoiceItem {
                    id: "rex_block".into(),
                    label: "Rex (rex_block)".into(),
                    badge: Some("Interactive Terminal seat".into()),
                    description: Some(
                        "Live same-session watching in Rex app/CLI; native OSC 7501 program_status"
                            .into(),
                    ),
                },
                ChoiceItem {
                    id: "tmux_pane".into(),
                    label: "tmux (tmux_pane)".into(),
                    badge: Some("Interactive Terminal seat".into()),
                    description: Some(
                        "Live same-session attach/switch in tmux; hardened draft_wait & copy-mode guards"
                            .into(),
                    ),
                },
                ChoiceItem {
                    id: "native_termd".into(),
                    label: "Orbit Native termd (native_termd)".into(),
                    badge: Some("Interactive Terminal seat".into()),
                    description: Some(
                        "Native orbit-protocol endpoint for Orbit TUI & future Orbit-App"
                            .into(),
                    ),
                },
                ChoiceItem {
                    id: "acp".into(),
                    label: "ACP v1 stdio (acp)".into(),
                    badge: Some("Headless ACP seat".into()),
                    description: Some(
                        "Headless JSON-RPC — cannot attach a terminal window; monitor in `orbit tui` Live"
                            .into(),
                    ),
                },
                ChoiceItem {
                    id: "external_card".into(),
                    label: "Manual Attention Cards (external_card)".into(),
                    badge: Some("Manual fallback".into()),
                    description: Some(
                        "Zero auto-injection; raises Human Gate Decision Cards only".into(),
                    ),
                },
            ],
            default_idx,
        ),
        UiLang::Zh => SingleSelectState::new(
            "5/6  默认唤醒传输后端（可随时在 ~/.config/orbit/settings.json 或 orbit transport 修改）",
            vec![
                ChoiceItem {
                    id: "auto".into(),
                    label: "自动按优先级回退".into(),
                    badge: Some("推荐".into()),
                    description: Some(
                        "native_termd > herdr_pane > rex_block > tmux_pane > acp > external_card"
                            .into(),
                    ),
                },
                ChoiceItem {
                    id: "herdr_pane".into(),
                    label: "Herdr (herdr_pane)".into(),
                    badge: Some("交互式终端 seat".into()),
                    description: Some(
                        "支持在 Herdr 同会话实时查看；内置 agent_status 与滚屏保护".into(),
                    ),
                },
                ChoiceItem {
                    id: "rex_block".into(),
                    label: "Rex (rex_block)".into(),
                    badge: Some("交互式终端 seat".into()),
                    description: Some(
                        "支持在 Rex 客户端/CLI 同会话实时查看；原生 OSC 7501 状态识别".into(),
                    ),
                },
                ChoiceItem {
                    id: "tmux_pane".into(),
                    label: "tmux (tmux_pane)".into(),
                    badge: Some("交互式终端 seat".into()),
                    description: Some(
                        "支持在 tmux 同会话 attach/切换查看；支持草稿等待与复制模式保护".into(),
                    ),
                },
                ChoiceItem {
                    id: "native_termd".into(),
                    label: "Orbit 原生 termd (native_termd)".into(),
                    badge: Some("交互式终端 seat".into()),
                    description: Some(
                        "面向 Orbit TUI 与未来 Orbit-App 的原生 orbit-protocol 协议端点".into(),
                    ),
                },
                ChoiceItem {
                    id: "acp".into(),
                    label: "ACP v1 stdio (acp)".into(),
                    badge: Some("Headless ACP seat".into()),
                    description: Some(
                        "无终端窗口（不可直接 attach 终端）；在 `orbit tui` Live 页实时监控"
                            .into(),
                    ),
                },
                ChoiceItem {
                    id: "external_card".into(),
                    label: "纯人工确认卡片 (external_card)".into(),
                    badge: Some("手动回退".into()),
                    description: Some("不自动注入按键，仅生成人工决策卡片".into()),
                },
            ],
            default_idx,
        ),
    }
}

pub fn build_confirm_picker(lang: UiLang) -> SingleSelectState {
    match lang {
        UiLang::En => SingleSelectState::new(
            "6/6  Confirm Installation",
            vec![
                ChoiceItem {
                    id: "install".into(),
                    label: "Install now".into(),
                    badge: Some("Recommended".into()),
                    description: None,
                },
                ChoiceItem {
                    id: "dry_run".into(),
                    label: "Dry-run (preview paths only, write nothing)".into(),
                    badge: None,
                    description: None,
                },
                ChoiceItem {
                    id: "back".into(),
                    label: "Back (re-select options)".into(),
                    badge: None,
                    description: None,
                },
                ChoiceItem {
                    id: "cancel".into(),
                    label: "Cancel".into(),
                    badge: None,
                    description: None,
                },
            ],
            0,
        ),
        UiLang::Zh => SingleSelectState::new(
            "6/6  确认安装",
            vec![
                ChoiceItem {
                    id: "install".into(),
                    label: "立即安装".into(),
                    badge: Some("推荐".into()),
                    description: None,
                },
                ChoiceItem {
                    id: "dry_run".into(),
                    label: "仅预演（预览写入路径，不修改文件）".into(),
                    badge: None,
                    description: None,
                },
                ChoiceItem {
                    id: "back".into(),
                    label: "返回重新选择".into(),
                    badge: None,
                    description: None,
                },
                ChoiceItem {
                    id: "cancel".into(),
                    label: "取消安装".into(),
                    badge: None,
                    description: None,
                },
            ],
            0,
        ),
    }
}

/// Run the full interactive single-choice / multi-choice global install wizard on an interactive TTY.
pub fn run_guided_install_wizard(
    defaults: &GuidedInstallDefaults,
) -> Result<GuidedInstallOutcome, OrbitError> {
    let ascii = detect_ascii_mode(defaults.ascii);
    let mut err = io::stderr();

    if let Some(ex) = defaults.existing.as_ref() {
        writeln!(err)?;
        if ascii {
            writeln!(
                err,
                "* Existing Orbit installation detected (v{})",
                ex.version
            )?;
        } else {
            let _ = execute!(
                err,
                SetForegroundColor(Color::Cyan),
                SetAttribute(Attribute::Bold),
                Print(format!(
                    "◉ Existing Orbit installation detected (v{}) / 检测到已安装 Orbit\n",
                    ex.version
                )),
                ResetColor
            );
        }
        writeln!(err, "  Config:    {}", ex.config_path)?;
        writeln!(err, "  Harnesses: {}", ex.harnesses.join(", "))?;
        writeln!(
            err,
            "  Skills:    {} ({})",
            ex.skills.len(),
            ex.skills.join(", ")
        )?;
        writeln!(err)?;
        let mut existing_picker = build_existing_install_picker(ex.language);
        if !run_single_select_tty(&mut existing_picker, ex.language, ascii)? {
            return Err(OrbitError::invalid(cancel_msg(ex.language)));
        }
        match existing_picker.selected_id().unwrap_or("refresh") {
            "refresh" => {
                return Ok(GuidedInstallOutcome {
                    language: ex.language,
                    profile: "existing".to_string(),
                    harnesses: ex.harnesses.clone(),
                    skills: ex.skills.clone(),
                    enable_tui_popup: ex.enable_tui_popup,
                    enable_global_router: ex.enable_global_router,
                    enable_local_index: ex.enable_local_index,
                    save_acp_harnesses: false,
                    default_transport: ex.default_transport.clone(),
                    dry_run: false,
                });
            }
            "reconfigure" => {}
            _ => return Err(OrbitError::invalid(cancel_msg(ex.language))),
        }
    }

    loop {
        writeln!(err)?;
        if ascii {
            writeln!(err, "* Orbit Guided Setup / Orbit 引导安装")?;
        } else {
            let _ = execute!(
                err,
                SetForegroundColor(Color::Cyan),
                SetAttribute(Attribute::Bold),
                Print("◉ Orbit Guided Setup"),
                ResetColor,
                SetForegroundColor(Color::DarkGrey),
                Print("  ·  "),
                ResetColor,
                SetAttribute(Attribute::Bold),
                Print("Orbit 引导安装\n"),
                ResetColor
            );
        }
        writeln!(err)?;

        // Step 1: Language (Single-Choice)
        let mut lang_picker = build_language_picker(defaults.initial_lang);
        if !run_single_select_tty(&mut lang_picker, defaults.initial_lang, ascii)? {
            return Err(OrbitError::invalid("installation cancelled by user"));
        }
        let lang = UiLang::from_code(lang_picker.selected_id().unwrap_or("en"));

        // Step 2: Profile (Single-Choice; Full recommended)
        let mut prof_picker = build_profile_picker(lang);
        if !run_single_select_tty(&mut prof_picker, lang, ascii)? {
            return Err(OrbitError::invalid(cancel_msg(lang)));
        }
        let profile = prof_picker.selected_id().unwrap_or("full").to_string();

        // Step 2b (ONLY if Custom): Multi-Choice Skills with descriptions
        let skills = if profile == "custom" {
            let mut sk_picker = build_custom_skills_picker(lang);
            if !run_multi_select_tty(&mut sk_picker, lang, ascii)? {
                return Err(OrbitError::invalid(cancel_msg(lang)));
            }
            sk_picker.selected_ids()
        } else {
            skills_for_profile(&profile)
        };

        // Step 3: Target Harnesses (Multi-Choice, auto-prechecked)
        let mut h_picker = build_harnesses_picker(
            lang,
            &defaults.detected_harnesses,
            &defaults.default_harnesses,
        );
        if !run_multi_select_tty(&mut h_picker, lang, ascii)? {
            return Err(OrbitError::invalid(cancel_msg(lang)));
        }
        let harnesses = h_picker.selected_ids();

        // Step 4: UI / TUI Setup (Single-Choice)
        let mut ui_picker = build_ui_picker(lang, defaults.default_tui_popup);
        if !run_single_select_tty(&mut ui_picker, lang, ascii)? {
            return Err(OrbitError::invalid(cancel_msg(lang)));
        }
        let ui_choice = ui_picker.selected_id().unwrap_or("tui");
        let enable_tui_popup = ui_choice == "tui_popup";

        // Step 5: Default Wake Transport (Single-Choice)
        let mut tr_picker = build_transport_picker(lang, &defaults.default_transport);
        if !run_single_select_tty(&mut tr_picker, lang, ascii)? {
            return Err(OrbitError::invalid(cancel_msg(lang)));
        }
        let default_transport = tr_picker.selected_id().unwrap_or("auto").to_string();

        // Always-on defaults per product contract:
        // - Conditional global router (~28 words, active only when ORBIT.md exists): always ON
        // - Save selected harnesses as default ACP config (`acp_harnesses`): always ON
        let enable_global_router = true;
        let save_acp_harnesses = true;
        let enable_local_index = defaults.default_local_index;

        // Compact summary before Step 6 confirm
        writeln!(err)?;
        print_summary(
            &mut err,
            lang,
            &profile,
            &harnesses,
            &skills,
            ui_choice,
            &default_transport,
            enable_local_index,
            ascii,
        )?;

        // Step 6: Confirm (Single-Choice)
        let mut confirm = build_confirm_picker(lang);
        if !run_single_select_tty(&mut confirm, lang, ascii)? {
            return Err(OrbitError::invalid(cancel_msg(lang)));
        }
        match confirm.selected_id().unwrap_or("install") {
            "install" => {
                return Ok(GuidedInstallOutcome {
                    language: lang,
                    profile,
                    harnesses,
                    skills,
                    enable_tui_popup,
                    enable_global_router,
                    enable_local_index,
                    save_acp_harnesses,
                    default_transport,
                    dry_run: false,
                });
            }
            "dry_run" => {
                return Ok(GuidedInstallOutcome {
                    language: lang,
                    profile,
                    harnesses,
                    skills,
                    enable_tui_popup,
                    enable_global_router,
                    enable_local_index,
                    save_acp_harnesses,
                    default_transport,
                    dry_run: true,
                });
            }
            "back" => continue,
            _ => return Err(OrbitError::invalid(cancel_msg(lang))),
        }
    }
}

fn cancel_msg(lang: UiLang) -> &'static str {
    match lang {
        UiLang::En => "installation cancelled by user",
        UiLang::Zh => "用户已取消安装",
    }
}

#[allow(clippy::too_many_arguments)]
fn print_summary(
    out: &mut impl Write,
    lang: UiLang,
    profile: &str,
    harnesses: &[String],
    skills: &[String],
    ui_choice: &str,
    default_transport: &str,
    local_index: bool,
    ascii: bool,
) -> io::Result<()> {
    let rule = if ascii {
        "----------------------------------------"
    } else {
        "────────────────────────────────────────"
    };
    writeln!(out, "{rule}")?;
    match lang {
        UiLang::En => {
            writeln!(out, "Summary:")?;
            writeln!(out, "  Language:      English (en)")?;
            writeln!(out, "  Profile:       {profile}")?;
            writeln!(
                out,
                "  Harnesses:     {} (saved as default ACP config)",
                harnesses.join(", ")
            )?;
            writeln!(
                out,
                "  Skills ({}):    {}",
                skills.len(),
                if skills.is_empty() {
                    "(none)".to_string()
                } else {
                    skills.join(", ")
                }
            )?;
            writeln!(out, "  UI / TUI:      {ui_choice}")?;
            writeln!(out, "  Transport:     {default_transport}")?;
            writeln!(
                out,
                "  Auto-enabled:  conditional global router (on), ACP defaults (on), local SQLite index ({})",
                if local_index { "on" } else { "off" }
            )?;
        }
        UiLang::Zh => {
            writeln!(out, "安装摘要：")?;
            writeln!(out, "  界面语言：     中文 (zh)")?;
            writeln!(out, "  安装方案：     {profile}")?;
            writeln!(
                out,
                "  目标工具：     {}（自动写入默认 ACP 配置）",
                harnesses.join(", ")
            )?;
            writeln!(
                out,
                "  安装技能 ({})： {}",
                skills.len(),
                if skills.is_empty() {
                    "(无)".to_string()
                } else {
                    skills.join(", ")
                }
            )?;
            writeln!(out, "  TUI 控制台：   {ui_choice}")?;
            writeln!(out, "  默认传输：     {default_transport}")?;
            writeln!(
                out,
                "  默认启用：     条件式全局路由 (开)、默认 ACP 工具配置 (开)、本地 SQLite 索引 ({})",
                if local_index { "开" } else { "关" }
            )?;
        }
    }
    writeln!(out, "{rule}")?;
    Ok(())
}

struct RawModeGuard;

impl RawModeGuard {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(io::stderr(), cursor::Show);
    }
}

fn run_single_select_tty(
    state: &mut SingleSelectState,
    lang: UiLang,
    ascii: bool,
) -> Result<bool, OrbitError> {
    let mut err = io::stderr();
    let _guard = RawModeGuard::enter()?;
    let _ = execute!(err, cursor::Hide);

    let mut drawn_lines = 0u16;
    loop {
        if drawn_lines > 0 {
            execute!(err, cursor::MoveUp(drawn_lines), cursor::MoveToColumn(0))?;
        }
        drawn_lines = render_single_select(&mut err, state, lang, ascii)?;
        err.flush()?;

        if let Event::Key(key) = event::read()? {
            match state.handle_key(key) {
                PickerAction::Continue => {}
                PickerAction::Confirm => {
                    execute!(
                        err,
                        cursor::MoveUp(drawn_lines),
                        cursor::MoveToColumn(0),
                        Clear(ClearType::FromCursorDown)
                    )?;
                    let ok_icon = if ascii { "ok" } else { "✓" };
                    execute!(
                        err,
                        SetForegroundColor(Color::Green),
                        Print(format!("{ok_icon} ")),
                        ResetColor,
                        SetAttribute(Attribute::Bold),
                        Print(&state.title),
                        SetAttribute(Attribute::Reset),
                        Print(": "),
                        SetForegroundColor(Color::Cyan),
                        Print(state.selected_label()),
                        ResetColor,
                        Print("\r\n")
                    )?;
                    err.flush()?;
                    return Ok(true);
                }
                PickerAction::Cancel => {
                    execute!(
                        err,
                        cursor::MoveUp(drawn_lines),
                        cursor::MoveToColumn(0),
                        Clear(ClearType::FromCursorDown)
                    )?;
                    err.flush()?;
                    return Ok(false);
                }
            }
        }
    }
}

fn run_multi_select_tty(
    state: &mut MultiSelectState,
    lang: UiLang,
    ascii: bool,
) -> Result<bool, OrbitError> {
    let mut err = io::stderr();
    let _guard = RawModeGuard::enter()?;
    let _ = execute!(err, cursor::Hide);

    let mut drawn_lines = 0u16;
    loop {
        if drawn_lines > 0 {
            execute!(err, cursor::MoveUp(drawn_lines), cursor::MoveToColumn(0))?;
        }
        drawn_lines = render_multi_select(&mut err, state, lang, ascii)?;
        err.flush()?;

        if let Event::Key(key) = event::read()? {
            match state.handle_key(key) {
                PickerAction::Continue => {}
                PickerAction::Confirm => {
                    execute!(
                        err,
                        cursor::MoveUp(drawn_lines),
                        cursor::MoveToColumn(0),
                        Clear(ClearType::FromCursorDown)
                    )?;
                    let ok_icon = if ascii { "ok" } else { "✓" };
                    let chosen = state.selected_ids();
                    let summary = if chosen.is_empty() {
                        "(none)".to_string()
                    } else {
                        chosen.join(", ")
                    };
                    execute!(
                        err,
                        SetForegroundColor(Color::Green),
                        Print(format!("{ok_icon} ")),
                        ResetColor,
                        SetAttribute(Attribute::Bold),
                        Print(&state.title),
                        SetAttribute(Attribute::Reset),
                        Print(": "),
                        SetForegroundColor(Color::Cyan),
                        Print(summary),
                        ResetColor,
                        Print("\r\n")
                    )?;
                    err.flush()?;
                    return Ok(true);
                }
                PickerAction::Cancel => {
                    execute!(
                        err,
                        cursor::MoveUp(drawn_lines),
                        cursor::MoveToColumn(0),
                        Clear(ClearType::FromCursorDown)
                    )?;
                    err.flush()?;
                    return Ok(false);
                }
            }
        }
    }
}

fn render_single_select(
    out: &mut impl Write,
    state: &SingleSelectState,
    lang: UiLang,
    ascii: bool,
) -> io::Result<u16> {
    let mut lines = 0u16;
    execute!(
        out,
        Clear(ClearType::CurrentLine),
        SetAttribute(Attribute::Bold),
        SetForegroundColor(Color::Cyan),
        Print(&state.title),
        ResetColor,
        SetAttribute(Attribute::Reset),
        Print("\r\n")
    )?;
    lines += 1;

    for (idx, item) in state.items.iter().enumerate() {
        let active = idx == state.cursor;
        let ptr = if active {
            if ascii { ">" } else { "❯" }
        } else {
            " "
        };
        let radio = if active {
            if ascii { "(*)" } else { "●" }
        } else if ascii {
            "( )"
        } else {
            "○"
        };
        execute!(out, Clear(ClearType::CurrentLine))?;
        if active {
            execute!(
                out,
                SetForegroundColor(Color::Cyan),
                SetAttribute(Attribute::Bold),
                Print(format!(" {ptr} {radio} {}", item.label)),
                ResetColor,
                SetAttribute(Attribute::Reset)
            )?;
        } else {
            execute!(out, Print(format!(" {ptr} {radio} {}", item.label)))?;
        }
        if let Some(badge) = item.badge.as_deref() {
            execute!(
                out,
                SetForegroundColor(Color::Green),
                Print(format!(" [{badge}]")),
                ResetColor
            )?;
        }
        if let Some(desc) = item.description.as_deref() {
            execute!(
                out,
                SetForegroundColor(Color::DarkGrey),
                Print(format!("  — {desc}")),
                ResetColor
            )?;
        }
        execute!(out, Print("\r\n"))?;
        lines += 1;
    }

    let hint = match (lang, ascii) {
        (UiLang::En, true) => "   (Up/Down move | Enter confirm | Esc cancel)",
        (UiLang::En, false) => "   ↑/↓ move · Enter confirm · Esc cancel",
        (UiLang::Zh, true) => "   (Up/Down move | Enter confirm | Esc cancel)",
        (UiLang::Zh, false) => "   ↑/↓ 移动 · Enter 确认 · Esc 取消",
    };
    execute!(
        out,
        Clear(ClearType::CurrentLine),
        SetForegroundColor(Color::DarkGrey),
        Print(hint),
        ResetColor,
        Print("\r\n")
    )?;
    lines += 1;
    Ok(lines)
}

fn render_multi_select(
    out: &mut impl Write,
    state: &MultiSelectState,
    lang: UiLang,
    ascii: bool,
) -> io::Result<u16> {
    let mut lines = 0u16;
    execute!(
        out,
        Clear(ClearType::CurrentLine),
        SetAttribute(Attribute::Bold),
        SetForegroundColor(Color::Cyan),
        Print(&state.title),
        ResetColor,
        SetAttribute(Attribute::Reset),
        Print("\r\n")
    )?;
    lines += 1;

    for (idx, item) in state.items.iter().enumerate() {
        let active = idx == state.cursor;
        let checked = state.selected.get(idx).copied().unwrap_or(false);
        let ptr = if active {
            if ascii { ">" } else { "❯" }
        } else {
            " "
        };
        let box_str = if checked {
            if ascii { "[x]" } else { "[✓]" }
        } else {
            "[ ]"
        };
        execute!(out, Clear(ClearType::CurrentLine))?;
        let color = if active {
            Color::Cyan
        } else if checked {
            Color::Green
        } else {
            Color::Reset
        };
        execute!(
            out,
            SetForegroundColor(color),
            Print(format!(" {ptr} {box_str} ")),
            ResetColor
        )?;
        if active {
            execute!(
                out,
                SetAttribute(Attribute::Bold),
                SetForegroundColor(Color::Cyan),
                Print(format!("{:<18}", item.label)),
                ResetColor,
                SetAttribute(Attribute::Reset)
            )?;
        } else {
            execute!(out, Print(format!("{:<18}", item.label)))?;
        }
        if let Some(badge) = item.badge.as_deref() {
            execute!(
                out,
                SetForegroundColor(Color::Yellow),
                Print(format!(" [{badge}]")),
                ResetColor
            )?;
        }
        if let Some(desc) = item.description.as_deref() {
            execute!(
                out,
                SetForegroundColor(Color::DarkGrey),
                Print(format!("  {desc}")),
                ResetColor
            )?;
        }
        execute!(out, Print("\r\n"))?;
        lines += 1;
    }

    let hint = match (lang, ascii) {
        (UiLang::En, true) => {
            "   (Up/Down move | Space toggle | a all | Enter confirm | Esc cancel)"
        }
        (UiLang::En, false) => "   ↑/↓ move · Space toggle · a all · Enter confirm · Esc cancel",
        (UiLang::Zh, true) => {
            "   (Up/Down move | Space toggle | a all | Enter confirm | Esc cancel)"
        }
        (UiLang::Zh, false) => "   ↑/↓ 移动 · Space 勾选 · a 全选 · Enter 确认 · Esc 取消",
    };
    execute!(
        out,
        Clear(ClearType::CurrentLine),
        SetForegroundColor(Color::DarkGrey),
        Print(hint),
        ResetColor,
        Print("\r\n")
    )?;
    lines += 1;
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: event::KeyEventState::NONE,
        }
    }

    #[test]
    fn single_select_wraps_numbers_and_confirms() {
        let mut s = build_profile_picker(UiLang::En);
        assert_eq!(s.selected_id(), Some("full"), "Full must be default");
        assert_eq!(s.handle_key(press(KeyCode::Up)), PickerAction::Continue);
        assert_eq!(s.selected_id(), Some("custom"));
        assert_eq!(
            s.handle_key(press(KeyCode::Char('2'))),
            PickerAction::Continue
        );
        assert_eq!(s.selected_id(), Some("core"));
        assert_eq!(s.handle_key(press(KeyCode::Enter)), PickerAction::Confirm);
    }

    #[test]
    fn multi_select_toggles_all_and_enforces_non_empty() {
        let mut m = build_harnesses_picker(
            UiLang::Zh,
            &["antigravity".into(), "pi".into()],
            &["antigravity".into(), "pi".into()],
        );
        assert_eq!(m.selected_ids(), vec!["pi", "antigravity"]);
        // Toggle all on, then all off -> Enter refused when require_non_empty == true!
        assert_eq!(
            m.handle_key(press(KeyCode::Char('a'))),
            PickerAction::Continue
        );
        assert_eq!(m.selected_ids().len(), SUPPORTED_HARNESSES.len());
        assert_eq!(
            m.handle_key(press(KeyCode::Char('a'))),
            PickerAction::Continue
        );
        assert!(m.selected_ids().is_empty());
        assert_eq!(m.handle_key(press(KeyCode::Enter)), PickerAction::Continue);
        // Toggle item 1 back on -> Enter confirms!
        assert_eq!(
            m.handle_key(press(KeyCode::Char(' '))),
            PickerAction::Continue
        );
        assert_eq!(m.selected_ids(), vec!["pi"]);
        assert_eq!(m.handle_key(press(KeyCode::Enter)), PickerAction::Confirm);
    }

    #[test]
    fn custom_skills_picker_includes_descriptions_in_en_and_zh() {
        for lang in [UiLang::En, UiLang::Zh] {
            let p = build_custom_skills_picker(lang);
            assert_eq!(p.items.len(), EMBEDDED_SKILLS.len());
            for item in &p.items {
                assert!(
                    item.description
                        .as_deref()
                        .is_some_and(|d| !d.trim().is_empty()),
                    "missing description for {} ({lang:?})",
                    item.id
                );
            }
        }
    }

    #[test]
    fn existing_install_picker_defaults_to_refresh_in_en_and_zh() {
        for lang in [UiLang::En, UiLang::Zh] {
            let mut p = build_existing_install_picker(lang);
            assert_eq!(p.selected_id(), Some("refresh"));
            assert_eq!(p.handle_key(press(KeyCode::Down)), PickerAction::Continue);
            assert_eq!(p.selected_id(), Some("reconfigure"));
            assert_eq!(p.handle_key(press(KeyCode::Enter)), PickerAction::Confirm);
        }
    }

    #[test]
    fn transport_picker_distinguishes_interactive_terminal_vs_headless_acp() {
        let p_en = build_transport_picker(UiLang::En, "rex_block");
        assert_eq!(p_en.selected_id(), Some("rex_block"));
        let acp_en = p_en
            .items
            .iter()
            .find(|i| i.id == "acp")
            .expect("acp option");
        assert_eq!(acp_en.badge.as_deref(), Some("Headless ACP seat"));
        assert!(
            acp_en
                .description
                .as_deref()
                .is_some_and(|d| d.contains("cannot attach a terminal window"))
        );
        let rex_en = p_en
            .items
            .iter()
            .find(|i| i.id == "rex_block")
            .expect("rex option");
        assert_eq!(rex_en.badge.as_deref(), Some("Interactive Terminal seat"));

        let p_zh = build_transport_picker(UiLang::Zh, "auto");
        assert_eq!(p_zh.selected_id(), Some("auto"));
        let acp_zh = p_zh
            .items
            .iter()
            .find(|i| i.id == "acp")
            .expect("acp zh option");
        assert_eq!(acp_zh.badge.as_deref(), Some("Headless ACP seat"));
        assert!(
            acp_zh
                .description
                .as_deref()
                .is_some_and(|d| d.contains("无终端窗口"))
        );
    }
}
