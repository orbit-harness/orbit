//! Tier 3B: Explicit Decision Card fallback (never spawns).

use orbit_core::v5::sessions::{SessionRecord, TransportKind};

use crate::transport::{
    BoxFuture, DeliveryReceipt, DeliveryStatus, TransportConfig, WakeContext, WakeTransport,
    WatchTarget,
};

pub struct ExternalCardTransport;

impl WakeTransport for ExternalCardTransport {
    fn kind(&self) -> TransportKind {
        TransportKind::ExternalCard
    }

    fn deliver<'a>(&'a self, ctx: &'a WakeContext) -> BoxFuture<'a, DeliveryReceipt> {
        Box::pin(async move {
            DeliveryReceipt {
                transport: TransportKind::ExternalCard,
                status: DeliveryStatus::FailedClosed {
                    reason: "external_card_required".to_string(),
                    detail: format!(
                        "role '{}' on task '{}' uses external_card transport; open Human Gate Decision Card",
                        ctx.target_role, ctx.task_id
                    ),
                },
                detail: "external_card fallback".to_string(),
                response_payload: None,
            }
        })
    }

    fn watch_target(&self, _seat: &SessionRecord, _cfg: &TransportConfig) -> WatchTarget {
        WatchTarget::NotSupported {
            reason: "Manual external_card seat — follow task progress on `orbit tui` Board"
                .to_string(),
        }
    }
}
