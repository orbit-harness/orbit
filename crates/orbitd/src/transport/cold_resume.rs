//! Tier 3A: Cold resume transport bounded strictly by `task.restart_limit`.

use std::time::Duration;

use orbit_core::v5::sessions::{SessionRecord, TransportKind};
use serde_json::json;
use tokio::process::Command;

use crate::transport::{
    BoxFuture, DeliveryReceipt, DeliveryStatus, TransportConfig, WakeContext, WakeTransport,
    WatchTarget, parse_cmd_handle,
};

pub struct ColdResumeTransport;

impl WakeTransport for ColdResumeTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::ColdResume
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            if ctx.prior_cold_resumes >= ctx.restart_limit {
                return DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "restart_limit_exceeded".to_string(),
                        detail: format!(
                            "cold_resume restart_limit reached ({}/{}) for role '{}'",
                            ctx.prior_cold_resumes, ctx.restart_limit, ctx.target_role
                        ),
                    },
                    detail: "restart_limit exceeded".to_string(),
                    response_payload: None,
                };
            }
            let Some(argv) = ctx.session.handle.as_deref().and_then(parse_cmd_handle) else {
                return DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "cold_resume_unconfigured".to_string(),
                        detail: "cold_resume seat requires an explicit cmd:<...> resume handle"
                            .to_string(),
                    },
                    detail: "missing cold_resume handle".to_string(),
                    response_payload: None,
                };
            };

            let (program, args) = (&argv[0], &argv[1..]);
            let dur = Duration::from_secs_f64(ctx.timeout_secs.clamp(0.5, 60.0));
            let mut cmd = Command::new(program);
            cmd.args(args)
                .current_dir(&ctx.root)
                .env("ORBIT_TASK_ID", &ctx.task_id)
                .env("ORBIT_TARGET_ROLE", &ctx.target_role)
                .env("ORBIT_WAKE_PROMPT", &ctx.prompt_text);

            match tokio::time::timeout(dur, cmd.output()).await {
                Ok(Ok(out)) if out.status.success() => DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::Delivered,
                    detail: format!(
                        "cold_resume succeeded ({}/{})",
                        ctx.prior_cold_resumes + 1,
                        ctx.restart_limit
                    ),
                    response_payload: Some(json!({
                        "stdout": String::from_utf8_lossy(&out.stdout).trim(),
                    })),
                },
                Ok(Ok(out)) => DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "cold_resume_failed".to_string(),
                        detail: format!(
                            "cold_resume exited with {:?}: {}",
                            out.status.code(),
                            String::from_utf8_lossy(&out.stderr).trim()
                        ),
                    },
                    detail: "cold_resume non-zero exit".to_string(),
                    response_payload: None,
                },
                Ok(Err(e)) => DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "cold_resume_failed".to_string(),
                        detail: format!("cold_resume spawn failed: {e}"),
                    },
                    detail: format!("cold_resume spawn failed: {e}"),
                    response_payload: None,
                },
                Err(_) => DeliveryReceipt {
                    transport: TransportKind::ColdResume,
                    status: DeliveryStatus::FailedClosed {
                        reason: "cold_resume_timeout".to_string(),
                        detail: "cold_resume command timed out".to_string(),
                    },
                    detail: "cold_resume timeout".to_string(),
                    response_payload: None,
                },
            }
        })
    }

    fn watch_target(&self, _seat: &SessionRecord, _cfg: &TransportConfig) -> WatchTarget {
        WatchTarget::NotSupported {
            reason: "Cold-resume seat has no standing live terminal window".to_string(),
        }
    }
}
