//! `orbit-termd` — headless native PTY/VT server library for Orbit.
//!
//! Strictly depends only on `orbit-protocol` and `orbit-vt` (zero `orbit-core`,
//! `orbit-actions`, `orbitd`, or `orbit-tui` dependencies). Invoked by `orbit termd`
//! inside the single `orbit` binary.

pub mod client;
pub mod error;
pub mod facts;
pub mod platform;
pub mod seat;
pub mod server;
pub mod writer;

pub use client::TermdClient;
pub use error::TermdError;
pub use facts::{OscFactScanner, ScanOutcome};
pub use platform::{EndpointLock, IpcListener, IpcStream, bind_listener, connect_stream};
pub use seat::{SeatHandle, SeatRuntimeConfig, spawn_seat};
pub use server::{
    METHOD_SERVER_STOP, ServerConfig, TermdServer, pid_file_for_endpoint, serve, serve_connection,
    serve_on_listener,
};
pub use writer::{PTY_WRITE_CHUNK_BYTES, PtyWriterHandle, WriteJobKind, WriteOutcome};

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use orbit_protocol::{ClientRole, SessionCreateParams, TermLiveness};

    #[tokio::test]
    async fn duplex_handshake_ping_list_and_lifecycle_smoke() {
        let server = TermdServer::new(ServerConfig::default());
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let srv = server.clone();
        let srv_task = tokio::spawn(async move {
            let _ = serve_connection(srv, server_io).await;
        });

        let mut client =
            TermdClient::connect_stream(client_io, "termd-unit-test", ClientRole::Interactive)
                .await
                .expect("handshake");
        let ping = client.ping().await.expect("ping");
        assert_eq!(ping.server_instance_id, server.server_instance_id);

        let initial = client.list_sessions().await.expect("initial list");
        assert!(initial.is_empty());

        #[cfg(unix)]
        let argv = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "sleep 10".to_string(),
        ];
        #[cfg(windows)]
        let argv = vec![
            "cmd.exe".to_string(),
            "/C".to_string(),
            "ping -n 10 127.0.0.1 > NUL".to_string(),
        ];

        let created = client
            .create_session(&SessionCreateParams {
                cwd: std::env::temp_dir().display().to_string(),
                argv,
                env: BTreeMap::new(),
                cols: 160,
                rows: 48,
                labels: BTreeMap::new(),
            })
            .await
            .expect("create_session");
        assert_eq!(created.generation, 1);
        assert_eq!((created.cols, created.rows), (160, 48));

        let summary = client.get_session(&created.term_id).await.expect("get");
        assert_eq!(summary.liveness, TermLiveness::Live);
        assert_eq!(summary.generation, 1);

        let terminated = client
            .terminate_session(&created.term_id)
            .await
            .expect("terminate");
        assert_eq!(terminated.liveness, TermLiveness::Exited);
        assert!(client.list_sessions().await.expect("empty list").is_empty());

        drop(client);
        let _ = srv_task.await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn session_summary_exposes_clean_and_nonzero_exit_codes() {
        use tokio::time::{Duration, sleep};

        let server = TermdServer::new(ServerConfig::default());
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let srv = server.clone();
        let srv_task = tokio::spawn(async move {
            let _ = serve_connection(srv, server_io).await;
        });

        let mut client =
            TermdClient::connect_stream(client_io, "termd-exit-code-test", ClientRole::Interactive)
                .await
                .expect("handshake");

        for expected_code in [0i32, 7i32] {
            let created = client
                .create_session(&SessionCreateParams {
                    cwd: std::env::temp_dir().display().to_string(),
                    argv: vec![
                        "/bin/sh".to_string(),
                        "-c".to_string(),
                        format!("exit {expected_code}"),
                    ],
                    env: BTreeMap::new(),
                    cols: 80,
                    rows: 24,
                    labels: BTreeMap::new(),
                })
                .await
                .expect("create_session");

            let mut final_summary = None;
            for _ in 0..80 {
                let s = client.get_session(&created.term_id).await.expect("get");
                if s.liveness == TermLiveness::Exited {
                    final_summary = Some(s);
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            let summary = final_summary.expect("child process should exit promptly");
            assert_eq!(summary.liveness, TermLiveness::Exited);
            assert_eq!(summary.exit_code, Some(expected_code));
            assert!(summary.signal.is_none());
            let _ = client.terminate_session(&created.term_id).await;
        }

        drop(client);
        let _ = srv_task.await;
    }
}
