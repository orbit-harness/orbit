//! Lightweight bilingual UI chrome (`en` / `zh`) for `orbit-tui` and the guided installer.
//!
//! Protocol/machine-parsed keys in `state.md` and `ORBIT.md` remain English so v4/v5 parsers,
//! `orbit doctor`, and cross-language agents stay 100% interoperable; only human-facing TUI
//! chrome and guided prompts localize when `language == "zh"` (or `ORBIT_LANG=zh`).

use std::path::Path;

use orbit_core::install::resolve_ui_language;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiLang {
    #[default]
    En,
    Zh,
}

impl UiLang {
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "zh_cn" | "zh-hans" | "chinese" | "中文" => Self::Zh,
            _ => Self::En,
        }
    }

    pub fn resolve(root: Option<&Path>) -> Self {
        Self::from_code(&resolve_ui_language(root))
    }

    pub fn as_code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Zh => "zh",
        }
    }

    pub fn tab_board(self) -> &'static str {
        match self {
            Self::En => "Board",
            Self::Zh => "看板",
        }
    }

    pub fn tab_live(self) -> &'static str {
        match self {
            Self::En => "Agents",
            Self::Zh => "智能体",
        }
    }

    pub fn tab_files(self) -> &'static str {
        match self {
            Self::En => "Files",
            Self::Zh => "文件",
        }
    }

    pub fn tab_diff(self) -> &'static str {
        match self {
            Self::En => "Diff",
            Self::Zh => "差异",
        }
    }

    pub fn section_active(self) -> &'static str {
        match self {
            Self::En => "ACTIVE",
            Self::Zh => "进行中",
        }
    }

    pub fn section_closed(self) -> &'static str {
        match self {
            Self::En => "CLOSED",
            Self::Zh => "已关闭",
        }
    }

    pub fn section_claims(self) -> &'static str {
        match self {
            Self::En => "CLAIMS",
            Self::Zh => "资源占用",
        }
    }

    pub fn section_worktrees(self) -> &'static str {
        match self {
            Self::En => "WORKTREES",
            Self::Zh => "工作树",
        }
    }

    pub fn stage_done_badge(self) -> &'static str {
        match self {
            Self::En => "done",
            Self::Zh => "已完成",
        }
    }

    pub fn resume_seat(self) -> &'static str {
        match self {
            Self::En => "w: resume",
            Self::Zh => "w: 恢复",
        }
    }
    pub fn retry_wake(self) -> &'static str {
        match self {
            Self::En => "w: retry",
            Self::Zh => "w: 重试",
        }
    }
    pub fn role_roster_title(self) -> &'static str {
        match self {
            Self::En => " Role Seat Roster",
            Self::Zh => " 角色席位",
        }
    }

    pub fn pending_cards_title(self) -> &'static str {
        match self {
            Self::En => "Pending Decision Cards",
            Self::Zh => "待处理决策卡",
        }
    }

    pub fn active_slices_title(self) -> &'static str {
        match self {
            Self::En => "Active Slices",
            Self::Zh => "活跃切片",
        }
    }

    pub fn live_turn_complete(self) -> &'static str {
        match self {
            Self::En => "Turn complete",
            Self::Zh => "本轮完成",
        }
    }

    pub fn live_perm_required(self) -> &'static str {
        match self {
            Self::En => "Permission required: ",
            Self::Zh => "需要权限确认: ",
        }
    }

    pub fn live_no_sessions(self) -> &'static str {
        match self {
            Self::En => "No active ACP sessions",
            Self::Zh => "暂无活跃 ACP 会话",
        }
    }
}
