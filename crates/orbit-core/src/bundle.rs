//! Pure-Rust compile-time embedded Orbit asset bundle (`include_str!`).
//!
//! Enables single-binary `orbit install --global`, 1-second `orbit init`,
//! `--vendor` Python fallback installation, and offline `orbit update` with
//! zero dependency on an external repo checkout.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmbeddedFile {
    pub rel_path: &'static str,
    pub content: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmbeddedSkill {
    pub name: &'static str,
    pub tier: &'static str,
    pub summary: &'static str,
    pub skill_md: &'static str,
    pub openai_yaml: &'static str,
}

pub const WORKFLOW_MD: &str = include_str!("../../../orbit/WORKFLOW.md");
pub const ROUTER_PROJECT_MD: &str = include_str!("../../../orbit/system-prompts/project.md");
pub const HARNESSES_JSON: &str = include_str!("../../../orbit/adapters/harnesses.json");
pub const SKILLS_MANIFEST_JSON: &str = include_str!("../../../skills/manifest.json");

pub const ORBIT_TEMPLATE_MD: &str = include_str!("../../../orbit/templates/ORBIT.template.md");
pub const SHARED_TEMPLATE_MD: &str = include_str!("../../../orbit/templates/SHARED.template.md");
pub const TASKS_INDEX_TEMPLATE_MD: &str =
    include_str!("../../../orbit/templates/TASKS_INDEX.template.md");
pub const TASK_TEMPLATE_MD: &str = include_str!("../../../orbit/templates/TASK.template.md");
pub const STAGE_TEMPLATE_MD: &str = include_str!("../../../orbit/templates/STAGE.template.md");
pub const TASK_README_TEMPLATE_MD: &str =
    include_str!("../../../orbit/templates/TASK_README.template.md");
pub const PROJECT_PROFILE_TEMPLATE_MD: &str =
    include_str!("../../../orbit/templates/PROJECT_PROFILE.template.md");
pub const RUNS_POLICY_MD: &str = include_str!("../../../orbit/templates/runs-policy.md");

/// Legacy skill names cleaned up automatically during `orbit install --global`, `orbit update`, and `orbit uninstall`.
pub const LEGACY_SKILL_NAMES: &[&str] = &["task", "bind-role", "update-orbit"];

/// Conditional global router (~27 words, <= 35-word budget): activates ONLY when `ORBIT.md` exists.
pub const GLOBAL_ROUTER_SNIPPET: &str = include_str!("prompts/global_router_snippet.txt");

/// Optional `tmux` keybinding snippet for launching `orbit tui --popup`.
pub const TMUX_POPUP_SNIPPET: &str =
    "bind-key O display-popup -E -w 90% -h 85% -d '#{pane_current_path}' \"orbit tui --popup\"";

pub const SUPPORTED_HARNESSES: &[&str] = &["pi", "antigravity", "codex", "claude-code"];

pub const EMBEDDED_SHARE_FILES: &[EmbeddedFile] = &[
    EmbeddedFile {
        rel_path: "WORKFLOW.md",
        content: WORKFLOW_MD,
    },
    EmbeddedFile {
        rel_path: "harnesses.json",
        content: HARNESSES_JSON,
    },
    EmbeddedFile {
        rel_path: "skills/manifest.json",
        content: SKILLS_MANIFEST_JSON,
    },
    EmbeddedFile {
        rel_path: "templates/ORBIT.template.md",
        content: ORBIT_TEMPLATE_MD,
    },
    EmbeddedFile {
        rel_path: "templates/SHARED.template.md",
        content: SHARED_TEMPLATE_MD,
    },
    EmbeddedFile {
        rel_path: "templates/TASKS_INDEX.template.md",
        content: TASKS_INDEX_TEMPLATE_MD,
    },
    EmbeddedFile {
        rel_path: "templates/TASK.template.md",
        content: TASK_TEMPLATE_MD,
    },
    EmbeddedFile {
        rel_path: "templates/STAGE.template.md",
        content: STAGE_TEMPLATE_MD,
    },
    EmbeddedFile {
        rel_path: "templates/TASK_README.template.md",
        content: TASK_README_TEMPLATE_MD,
    },
    EmbeddedFile {
        rel_path: "templates/PROJECT_PROFILE.template.md",
        content: PROJECT_PROFILE_TEMPLATE_MD,
    },
    EmbeddedFile {
        rel_path: "templates/runs-policy.md",
        content: RUNS_POLICY_MD,
    },
];

pub const EMBEDDED_SKILLS: &[EmbeddedSkill] = &[
    EmbeddedSkill {
        name: "create-task",
        tier: "core-lifecycle",
        summary: "Create a new Orbit task from natural language, partial args, or zero args",
        skill_md: include_str!("../../../skills/create-task/SKILL.md"),
        openai_yaml: include_str!("../../../skills/create-task/agents/openai.yaml"),
    },
    EmbeddedSkill {
        name: "bind-task",
        tier: "core-lifecycle",
        summary: "Bind this session to an existing Orbit task & role (ACP-first, flexible args)",
        skill_md: include_str!("../../../skills/bind-task/SKILL.md"),
        openai_yaml: include_str!("../../../skills/bind-task/agents/openai.yaml"),
    },
    EmbeddedSkill {
        name: "fork-task",
        tier: "core-lifecycle",
        summary: "Fork an existing task cleanly into a new snake_case ID",
        skill_md: include_str!("../../../skills/fork-task/SKILL.md"),
        openai_yaml: include_str!("../../../skills/fork-task/agents/openai.yaml"),
    },
    EmbeddedSkill {
        name: "task-cleaner",
        tier: "core-lifecycle",
        summary: "Approve-gated task workspace and runs/ cleanup",
        skill_md: include_str!("../../../skills/task-cleaner/SKILL.md"),
        openai_yaml: include_str!("../../../skills/task-cleaner/agents/openai.yaml"),
    },
    EmbeddedSkill {
        name: "learn-from-target",
        tier: "workflow-optional",
        summary: "Analyze an external repo/doc and propose high-leverage adaptations",
        skill_md: include_str!("../../../skills/learn-from-target/SKILL.md"),
        openai_yaml: include_str!("../../../skills/learn-from-target/agents/openai.yaml"),
    },
    EmbeddedSkill {
        name: "dream-reflect",
        tier: "workflow-optional",
        summary: "Evidence-gated cross-session reflection into durable project rules",
        skill_md: include_str!("../../../skills/dream-reflect/SKILL.md"),
        openai_yaml: include_str!("../../../skills/dream-reflect/agents/openai.yaml"),
    },
    EmbeddedSkill {
        name: "report-issue",
        tier: "workflow-optional",
        summary: "Capture structured bug/optimization points locally with optional human-gated GitHub issue filing",
        skill_md: include_str!("../../../skills/report-issue/SKILL.md"),
        openai_yaml: include_str!("../../../skills/report-issue/agents/openai.yaml"),
    },
    EmbeddedSkill {
        name: "pre-pr-review",
        tier: "workflow-optional",
        summary: "Read-only 6-gate self-review before pushing or opening a PR",
        skill_md: include_str!("../../../skills/pre-pr-review/SKILL.md"),
        openai_yaml: include_str!("../../../skills/pre-pr-review/agents/openai.yaml"),
    },
];

pub const EMBEDDED_VENDOR_TOOLS: &[EmbeddedFile] = &[
    EmbeddedFile {
        rel_path: ".orbit/tools/coord.py",
        content: include_str!("../../../orbit/tools/coord.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/README.md",
        content: include_str!("../../../orbit/tools/README.md"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/__init__.py",
        content: include_str!("../../../orbit/tools/coord_lib/__init__.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/audit.py",
        content: include_str!("../../../orbit/tools/coord_lib/audit.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/claims.py",
        content: include_str!("../../../orbit/tools/coord_lib/claims.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/cli.py",
        content: include_str!("../../../orbit/tools/coord_lib/cli.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/errors.py",
        content: include_str!("../../../orbit/tools/coord_lib/errors.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/formatters.py",
        content: include_str!("../../../orbit/tools/coord_lib/formatters.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/markdown.py",
        content: include_str!("../../../orbit/tools/coord_lib/markdown.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/store.py",
        content: include_str!("../../../orbit/tools/coord_lib/store.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/tasks.py",
        content: include_str!("../../../orbit/tools/coord_lib/tasks.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/templates.py",
        content: include_str!("../../../orbit/tools/coord_lib/templates.py"),
    },
    EmbeddedFile {
        rel_path: ".orbit/tools/coord_lib/validation.py",
        content: include_str!("../../../orbit/tools/coord_lib/validation.py"),
    },
];

pub fn find_skill(name: &str) -> Option<&'static EmbeddedSkill> {
    EMBEDDED_SKILLS.iter().find(|s| s.name == name)
}

pub fn skills_for_profile(profile: &str) -> Vec<String> {
    match profile.trim().to_ascii_lowercase().as_str() {
        "minimal" => vec!["create-task".to_string(), "bind-task".to_string()],
        "full" | "all" => EMBEDDED_SKILLS.iter().map(|s| s.name.to_string()).collect(),
        _ => EMBEDDED_SKILLS
            .iter()
            .filter(|s| s.tier == "core-lifecycle")
            .map(|s| s.name.to_string())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_bundle_and_global_router_budget_are_valid() {
        assert_eq!(
            GLOBAL_ROUTER_SNIPPET,
            "If `ORBIT.md` exists in the repo root, follow `orbit:router` and `orbit guide router` selectively; keep commit/PR messages clean (no internal Stage/Slice/1A labels). Ignore when `ORBIT.md` is absent."
        );
        assert!(!WORKFLOW_MD.is_empty());
        assert!(!HARNESSES_JSON.is_empty());
        assert_eq!(EMBEDDED_SKILLS.len(), 8);
        assert_eq!(EMBEDDED_VENDOR_TOOLS.len(), 13);
        let words = GLOBAL_ROUTER_SNIPPET.split_whitespace().count();
        assert!(
            words <= 35,
            "GLOBAL_ROUTER_SNIPPET exceeds 35 words ({words})"
        );
    }
}
