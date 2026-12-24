//! Isolated disposable local-SSD SQLite query cache for Orbit v5.
//!
//! Architectural guardrails (RFC 0002 §2.1 & Slice 2 Decision Lock):
//! - Strictly isolated outside `orbit-core` (keeps `orbit-core` 100% pure-Rust C-free).
//! - Lives ONLY on local SSD (`~/.cache/orbit/index.sqlite`, respecting `$ORBIT_CACHE_DIR`
//!   and `$XDG_CACHE_HOME`), NEVER inside `.orbit/` (GPFS/NFS WAL safety).
//! - 100% disposable and rebuildable from `JsonlDirStorage::open(..., OpenMode::ReadOnly)`.
//! - Automatically recovers from SQLite corruption by deleting and rebuilding the cache file.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use orbit_core::storage::{EventQuery, JsonlDirStorage, OpenMode, Storage};
use orbit_core::v4::reader::sha256_hex;
use orbit_core::v5::dag::ReadyItem;
use orbit_core::v5::now_rfc3339;
use orbit_core::v5::schema::{DepEdge, DepKind, WorkState};
use orbit_core::{OrbitError, validate_canonical_root};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

const INDEX_SCHEMA_VERSION: &str = "1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RebuildReport {
    pub db_path: String,
    pub repo_root: String,
    pub repo_key: String,
    pub tasks_indexed: usize,
    pub slices_indexed: usize,
    pub events_indexed: usize,
    pub claims_indexed: usize,
    pub recovered_from_corruption: bool,
    pub rebuilt_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexStatus {
    pub db_path: String,
    pub repo_root: String,
    pub repo_key: String,
    pub tasks_indexed: usize,
    pub slices_indexed: usize,
    pub events_indexed: usize,
    pub claims_indexed: usize,
    pub last_rebuilt_at: Option<String>,
    pub db_bytes: u64,
    pub recovered_from_corruption: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchHit {
    pub kind: String,
    pub task_id: String,
    pub item_id: String,
    pub snippet: String,
    pub ts: String,
}

/// Resolve the default local-SSD SQLite cache path (`~/.cache/orbit/index.sqlite`).
pub fn resolve_cache_db_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("ORBIT_CACHE_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("index.sqlite");
        }
    }
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("orbit").join("index.sqlite");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join(".cache")
                .join("orbit")
                .join("index.sqlite");
        }
    }
    std::env::temp_dir()
        .join("orbit-cache")
        .join("index.sqlite")
}

pub struct LocalIndex {
    db_path: PathBuf,
    conn: Connection,
    recovered_from_corruption: bool,
}

impl LocalIndex {
    /// Open (or create/recover) the local SQLite index at `db_path` (or default cache path).
    pub fn open(explicit_path: Option<&Path>) -> Result<Self, OrbitError> {
        let db_path = match explicit_path {
            Some(p) => p.to_path_buf(),
            None => resolve_cache_db_path(),
        };
        if db_path.components().any(|c| c.as_os_str() == ".orbit") {
            return Err(OrbitError::invalid(
                "orbit-index cache must live on local SSD (e.g. ~/.cache/orbit/index.sqlite), never inside .orbit/",
            ));
        }
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut recovered = false;
        let conn = match open_and_init(&db_path) {
            Ok(conn) => conn,
            Err(_) => {
                // Disposable cache: remove corrupt file + WAL/SHM sidecars and recreate cleanly.
                remove_db_files(&db_path);
                recovered = true;
                open_and_init(&db_path).map_err(|e| {
                    OrbitError::invalid(format!("failed to initialize local orbit-index: {e}"))
                })?
            }
        };

        Ok(Self {
            db_path,
            conn,
            recovered_from_corruption: recovered,
        })
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn recovered_from_corruption(&self) -> bool {
        self.recovered_from_corruption
    }

    /// Rebuild the cache entries for `root` from its read-only `JsonlDir` SSOT.
    pub fn rebuild_repo(&mut self, root: &Path) -> Result<RebuildReport, OrbitError> {
        let canonical = validate_canonical_root(root)?;
        let repo_root = canonical.to_string_lossy().into_owned();
        let repo_key = sha256_hex(repo_root.as_bytes());
        let storage = JsonlDirStorage::open(&canonical, OpenMode::ReadOnly)?;

        let tasks = storage.list_tasks(true)?;
        let claims = storage.list_claims()?;
        let rebuilt_at = now_rfc3339();

        let tx = self
            .conn
            .transaction()
            .map_err(|e| OrbitError::invalid(format!("sqlite begin tx: {e}")))?;

        tx.execute("DELETE FROM tasks WHERE repo_key = ?1", params![&repo_key])
            .map_err(sql_err)?;
        tx.execute("DELETE FROM slices WHERE repo_key = ?1", params![&repo_key])
            .map_err(sql_err)?;
        tx.execute("DELETE FROM events WHERE repo_key = ?1", params![&repo_key])
            .map_err(sql_err)?;
        tx.execute("DELETE FROM claims WHERE repo_key = ?1", params![&repo_key])
            .map_err(sql_err)?;

        let mut slices_indexed = 0usize;
        let mut events_indexed = 0usize;

        {
            let mut ins_task = tx
                .prepare(
                    "INSERT INTO tasks (repo_key, task_id, goal, state, mode, stage, owner, planner, next_action, depends_json, updated_at, board_revision)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                )
                .map_err(sql_err)?;
            let mut ins_slice = tx
                .prepare(
                    "INSERT INTO slices (repo_key, task_id, slice_id, title, attempt_id, owner, state, outcome, depends_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                )
                .map_err(sql_err)?;
            let mut ins_event = tx
                .prepare(
                    "INSERT INTO events (repo_key, task_id, event_id, parent_id, ts, actor, kind, msg)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .map_err(sql_err)?;

            for task in &tasks {
                let deps_json = serde_json::to_string(&task.depends_on)
                    .map_err(|e| OrbitError::invalid(e.to_string()))?;
                ins_task
                    .execute(params![
                        &repo_key,
                        &task.task_id,
                        &task.goal,
                        task.state.as_str(),
                        task.mode.as_str(),
                        &task.stage,
                        &task.owner,
                        &task.planner,
                        &task.next,
                        &deps_json,
                        &task.updated_at,
                        &task.board_revision,
                    ])
                    .map_err(sql_err)?;

                for slice in &task.slices {
                    let sdeps_json = serde_json::to_string(&slice.depends_on)
                        .map_err(|e| OrbitError::invalid(e.to_string()))?;
                    ins_slice
                        .execute(params![
                            &repo_key,
                            &task.task_id,
                            &slice.slice_id,
                            &slice.title,
                            slice.attempt_id as i64,
                            slice.owner.as_deref().unwrap_or(""),
                            slice.state.as_str(),
                            slice.outcome.map(|o| o.as_str()).unwrap_or(""),
                            &sdeps_json,
                            &slice.updated_at,
                        ])
                        .map_err(sql_err)?;
                    slices_indexed += 1;
                }

                let events = storage.get_events(&task.task_id, &EventQuery::default())?;
                for ev in &events {
                    let msg = ev
                        .payload
                        .get("msg")
                        .or_else(|| ev.payload.get("summary"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let kind_str = serde_json::to_value(ev.kind)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_else(|| "event".to_string());
                    ins_event
                        .execute(params![
                            &repo_key,
                            &task.task_id,
                            &ev.id,
                            ev.parent_id.as_deref().unwrap_or(""),
                            &ev.ts,
                            &ev.actor,
                            &kind_str,
                            msg,
                        ])
                        .map_err(sql_err)?;
                    events_indexed += 1;
                }
            }
        }

        {
            let mut ins_claim = tx
                .prepare(
                    "INSERT INTO claims (repo_key, claim_id, task_id, session, resources_json, since, liveness)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .map_err(sql_err)?;
            for claim in &claims {
                let res_json = serde_json::to_string(&claim.resources)
                    .map_err(|e| OrbitError::invalid(e.to_string()))?;
                ins_claim
                    .execute(params![
                        &repo_key,
                        &claim.claim_id,
                        &claim.task,
                        &claim.session,
                        &res_json,
                        &claim.since,
                        claim.liveness.as_str(),
                    ])
                    .map_err(sql_err)?;
            }
        }

        tx.execute(
            "INSERT OR REPLACE INTO repos (repo_key, repo_root, last_rebuilt_at) VALUES (?1, ?2, ?3)",
            params![&repo_key, &repo_root, &rebuilt_at],
        )
        .map_err(sql_err)?;

        tx.commit().map_err(sql_err)?;

        Ok(RebuildReport {
            db_path: self.db_path.to_string_lossy().into_owned(),
            repo_root,
            repo_key,
            tasks_indexed: tasks.len(),
            slices_indexed,
            events_indexed,
            claims_indexed: claims.len(),
            recovered_from_corruption: self.recovered_from_corruption,
            rebuilt_at,
        })
    }

    /// Ensure the repo has been indexed at least once (lazy rebuild if empty or recovered).
    pub fn ensure_indexed(&mut self, root: &Path) -> Result<(), OrbitError> {
        let canonical = validate_canonical_root(root)?;
        let repo_key = sha256_hex(canonical.to_string_lossy().as_bytes());
        let exists: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM repos WHERE repo_key = ?1",
                params![&repo_key],
                |r| r.get(0),
            )
            .map_err(sql_err)?;
        if exists == 0 {
            let _ = self.rebuild_repo(&canonical)?;
        }
        Ok(())
    }

    pub fn status(&self, root: &Path) -> Result<IndexStatus, OrbitError> {
        let canonical = validate_canonical_root(root)?;
        let repo_root = canonical.to_string_lossy().into_owned();
        let repo_key = sha256_hex(repo_root.as_bytes());

        let count = |table: &str| -> Result<usize, OrbitError> {
            let sql = format!("SELECT COUNT(*) FROM {table} WHERE repo_key = ?1");
            let n: i64 = self
                .conn
                .query_row(&sql, params![&repo_key], |r| r.get(0))
                .map_err(sql_err)?;
            Ok(n as usize)
        };
        let last_rebuilt_at: Option<String> = self
            .conn
            .query_row(
                "SELECT last_rebuilt_at FROM repos WHERE repo_key = ?1",
                params![&repo_key],
                |r| r.get(0),
            )
            .ok();
        let db_bytes = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);

        let tasks_indexed = count("tasks")?;
        let slices_indexed = count("slices")?;
        let events_indexed = count("events")?;
        let claims_indexed = count("claims")?;

        Ok(IndexStatus {
            db_path: self.db_path.to_string_lossy().into_owned(),
            repo_root,
            repo_key,
            tasks_indexed,
            slices_indexed,
            events_indexed,
            claims_indexed,
            last_rebuilt_at,
            db_bytes,
            recovered_from_corruption: self.recovered_from_corruption,
        })
    }

    /// Fast indexed substring search across tasks, slices, and events for `root`.
    pub fn search(
        &self,
        root: &Path,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, OrbitError> {
        let canonical = validate_canonical_root(root)?;
        let repo_key = sha256_hex(canonical.to_string_lossy().as_bytes());
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(OrbitError::invalid("search query cannot be empty"));
        }
        let pattern = format!("%{}%", trimmed.to_ascii_lowercase());
        let cap = limit.clamp(1, 500) as i64;
        let mut hits = Vec::new();

        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT task_id, goal, next_action, updated_at FROM tasks
                     WHERE repo_key = ?1
                       AND (LOWER(task_id) LIKE ?2 OR LOWER(goal) LIKE ?2 OR LOWER(next_action) LIKE ?2 OR LOWER(stage) LIKE ?2)
                     ORDER BY task_id ASC LIMIT ?3",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![&repo_key, &pattern, cap], |r| {
                    Ok(SearchHit {
                        kind: "task".to_string(),
                        task_id: r.get(0)?,
                        item_id: r.get(0)?,
                        snippet: format!(
                            "{} (next: {})",
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?
                        ),
                        ts: r.get(3)?,
                    })
                })
                .map_err(sql_err)?;
            for row in rows {
                hits.push(row.map_err(sql_err)?);
            }
        }

        if (hits.len() as i64) < cap {
            let rem = cap - hits.len() as i64;
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT task_id, slice_id, title, updated_at FROM slices
                     WHERE repo_key = ?1
                       AND (LOWER(slice_id) LIKE ?2 OR LOWER(title) LIKE ?2 OR LOWER(owner) LIKE ?2)
                     ORDER BY task_id ASC, slice_id ASC LIMIT ?3",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![&repo_key, &pattern, rem], |r| {
                    Ok(SearchHit {
                        kind: "slice".to_string(),
                        task_id: r.get(0)?,
                        item_id: r.get(1)?,
                        snippet: r.get(2)?,
                        ts: r.get(3)?,
                    })
                })
                .map_err(sql_err)?;
            for row in rows {
                hits.push(row.map_err(sql_err)?);
            }
        }

        if (hits.len() as i64) < cap {
            let rem = cap - hits.len() as i64;
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT task_id, event_id, actor, msg, ts FROM events
                     WHERE repo_key = ?1
                       AND (LOWER(msg) LIKE ?2 OR LOWER(actor) LIKE ?2 OR LOWER(kind) LIKE ?2)
                     ORDER BY rowid DESC LIMIT ?3",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(params![&repo_key, &pattern, rem], |r| {
                    Ok(SearchHit {
                        kind: "event".to_string(),
                        task_id: r.get(0)?,
                        item_id: r.get(1)?,
                        snippet: format!("{}: {}", r.get::<_, String>(2)?, r.get::<_, String>(3)?),
                        ts: r.get(4)?,
                    })
                })
                .map_err(sql_err)?;
            for row in rows {
                hits.push(row.map_err(sql_err)?);
            }
        }

        Ok(hits)
    }

    /// Fast indexed zero-blocker `ready` query for tasks or a task's slices.
    pub fn ready_items(
        &self,
        root: &Path,
        task_filter: Option<&str>,
    ) -> Result<Vec<ReadyItem>, OrbitError> {
        let canonical = validate_canonical_root(root)?;
        let repo_key = sha256_hex(canonical.to_string_lossy().as_bytes());

        if let Some(tid) = task_filter {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT slice_id, title, owner, state, depends_json FROM slices
                     WHERE repo_key = ?1 AND task_id = ?2 ORDER BY slice_id ASC",
                )
                .map_err(sql_err)?;
            let mut rows_data = Vec::new();
            let mut states: HashMap<String, WorkState> = HashMap::new();
            let rows = stmt
                .query_map(params![&repo_key, tid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(sql_err)?;
            for row in rows {
                let (sid, title, owner, st_str, deps_json) = row.map_err(sql_err)?;
                let st = WorkState::parse_str(&st_str).unwrap_or(WorkState::Ready);
                states.insert(sid.clone(), st);
                rows_data.push((sid, title, owner, st, deps_json));
            }
            let mut out = Vec::new();
            for (sid, title, owner, st, deps_json) in rows_data {
                if st != WorkState::Ready {
                    continue;
                }
                let deps: Vec<DepEdge> = serde_json::from_str(&deps_json).unwrap_or_default();
                let blocked = deps.iter().any(|e| {
                    e.kind == DepKind::Blocks && states.get(&e.target_id) != Some(&WorkState::Done)
                });
                if !blocked {
                    out.push(ReadyItem {
                        id: format!("{tid}:{sid}"),
                        task_id: tid.to_string(),
                        slice_id: Some(sid),
                        title,
                        state: st,
                        owner: if owner.is_empty() { None } else { Some(owner) },
                    });
                }
            }
            return Ok(out);
        }

        let mut stmt = self
            .conn
            .prepare(
                "SELECT task_id, goal, owner, state, depends_json FROM tasks
                 WHERE repo_key = ?1 ORDER BY task_id ASC",
            )
            .map_err(sql_err)?;
        let mut rows_data = Vec::new();
        let mut done_set: HashSet<String> = HashSet::new();
        let rows = stmt
            .query_map(params![&repo_key], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(sql_err)?;
        for row in rows {
            let (tid, goal, owner, st_str, deps_json) = row.map_err(sql_err)?;
            let st = WorkState::parse_str(&st_str).unwrap_or(WorkState::Ready);
            if st == WorkState::Done {
                done_set.insert(tid.clone());
            }
            rows_data.push((tid, goal, owner, st, deps_json));
        }
        let mut out = Vec::new();
        for (tid, goal, owner, st, deps_json) in rows_data {
            if st != WorkState::Ready {
                continue;
            }
            let deps: Vec<DepEdge> = serde_json::from_str(&deps_json).unwrap_or_default();
            let blocked = deps
                .iter()
                .any(|e| e.kind == DepKind::Blocks && !done_set.contains(&e.target_id));
            if !blocked {
                out.push(ReadyItem {
                    id: tid.clone(),
                    task_id: tid,
                    slice_id: None,
                    title: goal,
                    state: st,
                    owner: if owner.is_empty() { None } else { Some(owner) },
                });
            }
        }
        Ok(out)
    }
}

fn open_and_init(db_path: &Path) -> Result<Connection, rusqlite::Error> {
    let conn = Connection::open(db_path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "busy_timeout", 3000)?;
    let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if !check.eq_ignore_ascii_case("ok") {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(check),
        ));
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS repos (
            repo_key TEXT PRIMARY KEY,
            repo_root TEXT NOT NULL,
            last_rebuilt_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS tasks (
            repo_key TEXT NOT NULL,
            task_id TEXT NOT NULL,
            goal TEXT NOT NULL,
            state TEXT NOT NULL,
            mode TEXT NOT NULL,
            stage TEXT NOT NULL,
            owner TEXT NOT NULL,
            planner TEXT NOT NULL,
            next_action TEXT NOT NULL,
            depends_json TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            board_revision TEXT NOT NULL,
            PRIMARY KEY (repo_key, task_id)
        );
        CREATE TABLE IF NOT EXISTS slices (
            repo_key TEXT NOT NULL,
            task_id TEXT NOT NULL,
            slice_id TEXT NOT NULL,
            title TEXT NOT NULL,
            attempt_id INTEGER NOT NULL,
            owner TEXT NOT NULL,
            state TEXT NOT NULL,
            outcome TEXT NOT NULL,
            depends_json TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (repo_key, task_id, slice_id)
        );
        CREATE TABLE IF NOT EXISTS events (
            repo_key TEXT NOT NULL,
            task_id TEXT NOT NULL,
            event_id TEXT NOT NULL,
            parent_id TEXT NOT NULL,
            ts TEXT NOT NULL,
            actor TEXT NOT NULL,
            kind TEXT NOT NULL,
            msg TEXT NOT NULL,
            PRIMARY KEY (repo_key, task_id, event_id)
        );
        CREATE TABLE IF NOT EXISTS claims (
            repo_key TEXT NOT NULL,
            claim_id TEXT NOT NULL,
            task_id TEXT NOT NULL,
            session TEXT NOT NULL,
            resources_json TEXT NOT NULL,
            since TEXT NOT NULL,
            liveness TEXT NOT NULL,
            PRIMARY KEY (repo_key, claim_id)
        );
        CREATE INDEX IF NOT EXISTS idx_tasks_state ON tasks (repo_key, state);
        CREATE INDEX IF NOT EXISTS idx_slices_task_state ON slices (repo_key, task_id, state);
        CREATE INDEX IF NOT EXISTS idx_events_task ON events (repo_key, task_id);",
    )?;
    conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('schema_version', ?1)",
        params![INDEX_SCHEMA_VERSION],
    )?;
    Ok(conn)
}

fn remove_db_files(db_path: &Path) {
    let _ = fs::remove_file(db_path);
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = fs::remove_file(&wal);
    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = fs::remove_file(&shm);
}

fn sql_err(err: rusqlite::Error) -> OrbitError {
    OrbitError::invalid(format!("orbit-index sqlite error: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::storage::CreateTaskRequest;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("orbit-index-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(&dir).unwrap()
    }

    #[test]
    fn rebuild_search_and_recover_from_corruption() {
        let repo = temp_dir("repo");
        let cache = temp_dir("cache");
        let db = cache.join("index.sqlite");

        let mut store = JsonlDirStorage::open(&repo, OpenMode::ReadWrite).unwrap();
        store
            .create_task(CreateTaskRequest::simple(
                "auth_fix",
                "Implement OAuth state token",
                "planner/p1",
            ))
            .unwrap();

        let mut idx = LocalIndex::open(Some(&db)).unwrap();
        let rep = idx.rebuild_repo(&repo).unwrap();
        assert_eq!(rep.tasks_indexed, 1);
        assert!(!rep.recovered_from_corruption);
        let hits = idx.search(&repo, "oauth", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].task_id, "auth_fix");
        let ready = idx.ready_items(&repo, None).unwrap();
        assert_eq!(ready.len(), 1);
        drop(idx);

        // Corrupt the SQLite file and verify automatic recovery.
        fs::write(&db, b"not a valid sqlite database bytes!").unwrap();
        let mut recovered = LocalIndex::open(Some(&db)).unwrap();
        assert!(recovered.recovered_from_corruption());
        let rep2 = recovered.rebuild_repo(&repo).unwrap();
        assert_eq!(rep2.tasks_indexed, 1);

        // Refuse placing cache inside .orbit/
        let bad_path = repo.join(".orbit").join("index.sqlite");
        assert!(LocalIndex::open(Some(&bad_path)).is_err());

        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&cache);
    }
}
