use orbit_core::OrbitError;

#[derive(Debug, Clone, Copy)]
pub struct GuideTopic {
    pub name: &'static str,
    pub summary: &'static str,
    pub content: &'static str,
}

const TOPICS: &[GuideTopic] = &[
    GuideTopic {
        name: "workflow",
        summary: "On-demand task workflow, roles, acceptance gates, claims, and closure",
        content: include_str!("../../../../orbit/WORKFLOW.md"),
    },
    GuideTopic {
        name: "protocol",
        summary: "Orbit extension and integration protocol (UI, Skills, Adapters)",
        content: include_str!("../../../../orbit/PROTOCOL.md"),
    },
    GuideTopic {
        name: "tools",
        summary: "Coordination CLI rules, commands, and exit codes",
        content: include_str!("../../../../orbit/tools/README.md"),
    },
    GuideTopic {
        name: "router",
        summary: "Always-on <=110-word AGENTS.md router template",
        content: include_str!("../../../../orbit/system-prompts/project.md"),
    },
    GuideTopic {
        name: "runs",
        summary: "Task runs/ and shared/ artifact lifecycle policy",
        content: include_str!("../../../../orbit/templates/runs-policy.md"),
    },
    GuideTopic {
        name: "trust",
        summary: "Local-first threat model, trust.json sunset, and global-only executable path boundaries",
        content: include_str!("../../../../SECURITY.md"),
    },
];

pub fn list_topics() -> &'static [GuideTopic] {
    TOPICS
}

pub fn get_topic(name: &str) -> Result<&'static GuideTopic, OrbitError> {
    let key = name.trim().to_ascii_lowercase();
    TOPICS.iter().find(|t| t.name == key).ok_or_else(|| {
        let names: Vec<&str> = TOPICS.iter().map(|t| t.name).collect();
        OrbitError::invalid(format!(
            "unknown guide topic '{name}'; available topics: {}",
            names.join(", ")
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_guides_load_and_respect_router_budget() {
        let router = get_topic("router").unwrap();
        assert!(router.content.split_whitespace().count() <= 110);
        let wf = get_topic("workflow").unwrap();
        assert!(wf.content.contains("Task-local workflow"));
        let trust = get_topic("trust").unwrap();
        assert!(trust.content.contains("trust.json"));
        assert!(trust.content.contains("not an OS kernel sandbox"));
        let err = get_topic("nonexistent").unwrap_err();
        assert_eq!(err.code, 2);
    }
}
