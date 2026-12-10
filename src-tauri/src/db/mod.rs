pub mod migrations;
pub mod models;

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::error::{AppError, AppResult};
use crate::settings::{AppConfig, SettingsOverrides};
use models::{
    CriticalFile, CriticalFileContent, FileNote, Finding, FindingSource, ProviderKind, PullRequest,
    RegistryRef, Review, ReviewFile, ReviewStatus, ReviewTrigger, Server, ServerInput, Severity,
    Side, Skill, SkillFile, SkillInput, TicketRef, TicketSource, TicketSourceInput,
    TicketSourceKind, TrackedPr, Verdict,
};

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub struct Db {
    conn: Mutex<Connection>,
}

const KV_GLOBAL_SETTINGS: &str = "global_settings";
const KV_APP_CONFIG: &str = "app_config";

impl Db {
    pub fn open(path: &Path) -> AppResult<Self> {
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> AppResult<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> AppResult<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        migrations::run(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> AppResult<T> {
        let conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(f(&conn)?)
    }

    // ---- key/value -------------------------------------------------------

    fn kv_get<T: serde::de::DeserializeOwned + Default>(&self, key: &str) -> AppResult<T> {
        let raw: Option<String> = self.with(|c| {
            c.query_row("SELECT value FROM app_kv WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
        })?;
        Ok(match raw {
            Some(s) => serde_json::from_str(&s)?,
            None => T::default(),
        })
    }

    fn kv_set<T: serde::Serialize>(&self, key: &str, value: &T) -> AppResult<()> {
        let raw = serde_json::to_string(value)?;
        self.with(|c| {
            c.execute(
                "INSERT INTO app_kv (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, raw],
            )
        })?;
        Ok(())
    }

    pub fn global_settings(&self) -> AppResult<SettingsOverrides> {
        self.kv_get(KV_GLOBAL_SETTINGS)
    }

    pub fn set_global_settings(&self, s: &SettingsOverrides) -> AppResult<()> {
        self.kv_set(KV_GLOBAL_SETTINGS, s)
    }

    pub fn app_config(&self) -> AppResult<AppConfig> {
        self.kv_get(KV_APP_CONFIG)
    }

    pub fn set_app_config(&self, c: &AppConfig) -> AppResult<()> {
        self.kv_set(KV_APP_CONFIG, c)
    }

    // ---- servers ---------------------------------------------------------

    fn server_from_row(r: &Row) -> rusqlite::Result<Server> {
        let kind: String = r.get("kind")?;
        let settings: String = r.get("settings")?;
        Ok(Server {
            id: r.get("id")?,
            kind: parsed_or(
                ProviderKind::parse(&kind),
                ProviderKind::Github,
                "provider kind",
                &kind,
            ),
            name: r.get("name")?,
            base_url: r.get("base_url")?,
            username: r.get("username")?,
            pr_scope: r.get("pr_scope")?,
            settings: json_or_default(&settings, "server settings"),
            created_at: r.get("created_at")?,
        })
    }

    pub fn list_servers(&self) -> AppResult<Vec<Server>> {
        self.with(|c| {
            let mut stmt = c.prepare("SELECT * FROM servers ORDER BY name COLLATE NOCASE")?;
            let rows = stmt.query_map([], Self::server_from_row)?;
            rows.collect()
        })
    }

    pub fn get_server(&self, id: &str) -> AppResult<Server> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM servers WHERE id = ?1",
                [id],
                Self::server_from_row,
            )
            .optional()
        })?
        .ok_or_else(|| AppError::NotFound(format!("server {id}")))
    }

    pub fn insert_server(&self, input: &ServerInput) -> AppResult<Server> {
        let id = new_id();
        self.with(|c| {
            c.execute(
                "INSERT INTO servers (id, kind, name, base_url, pr_scope, settings, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, '{}', ?6)",
                params![
                    id,
                    input.kind.as_str(),
                    input.name.trim(),
                    normalize_base_url(&input.base_url),
                    non_empty(input.pr_scope.as_deref()),
                    now()
                ],
            )
        })?;
        self.get_server(&id)
    }

    pub fn update_server(&self, id: &str, input: &ServerInput) -> AppResult<Server> {
        self.with(|c| {
            c.execute(
                "UPDATE servers SET kind = ?2, name = ?3, base_url = ?4, pr_scope = ?5 WHERE id = ?1",
                params![
                    id,
                    input.kind.as_str(),
                    input.name.trim(),
                    normalize_base_url(&input.base_url),
                    non_empty(input.pr_scope.as_deref()),
                ],
            )
        })?;
        self.get_server(id)
    }

    pub fn set_server_username(&self, id: &str, username: &str) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "UPDATE servers SET username = ?2 WHERE id = ?1",
                params![id, username],
            )
        })?;
        Ok(())
    }

    pub fn set_server_settings(&self, id: &str, s: &SettingsOverrides) -> AppResult<()> {
        let raw = serde_json::to_string(s)?;
        self.with(|c| {
            c.execute(
                "UPDATE servers SET settings = ?2 WHERE id = ?1",
                params![id, raw],
            )
        })?;
        Ok(())
    }

    pub fn delete_server(&self, id: &str) -> AppResult<()> {
        self.with(|c| c.execute("DELETE FROM servers WHERE id = ?1", [id]))?;
        Ok(())
    }

    // ---- repo settings ---------------------------------------------------

    pub fn repo_settings(
        &self,
        server_id: &str,
        repo: &str,
    ) -> AppResult<Option<SettingsOverrides>> {
        let raw: Option<String> = self.with(|c| {
            c.query_row(
                "SELECT settings FROM repo_settings WHERE server_id = ?1 AND repo = ?2",
                params![server_id, repo],
                |r| r.get(0),
            )
            .optional()
        })?;
        Ok(raw.map(|s| json_or_default(&s, "repo settings")))
    }

    pub fn set_repo_settings(
        &self,
        server_id: &str,
        repo: &str,
        s: &SettingsOverrides,
    ) -> AppResult<()> {
        if *s == SettingsOverrides::default() {
            self.with(|c| {
                c.execute(
                    "DELETE FROM repo_settings WHERE server_id = ?1 AND repo = ?2",
                    params![server_id, repo],
                )
            })?;
            return Ok(());
        }
        let raw = serde_json::to_string(s)?;
        self.with(|c| {
            c.execute(
                "INSERT INTO repo_settings (server_id, repo, settings) VALUES (?1, ?2, ?3)
                 ON CONFLICT(server_id, repo) DO UPDATE SET settings = excluded.settings",
                params![server_id, repo, raw],
            )
        })?;
        Ok(())
    }

    pub fn list_repo_settings(
        &self,
        server_id: &str,
    ) -> AppResult<Vec<(String, SettingsOverrides)>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT repo, settings FROM repo_settings WHERE server_id = ?1 ORDER BY repo",
            )?;
            let rows = stmt.query_map([server_id], |r| {
                let raw: String = r.get(1)?;
                Ok((r.get(0)?, json_or_default(&raw, "repo settings")))
            })?;
            rows.collect()
        })
    }

    // ---- skills ----------------------------------------------------------

    fn skill_from_row(r: &Row) -> rusqlite::Result<Skill> {
        Ok(Skill {
            id: r.get("id")?,
            server_id: r.get("server_id")?,
            repo: r.get("repo")?,
            name: r.get("name")?,
            description: r.get("description")?,
            path: r.get("path")?,
            content: r.get("content")?,
            registry: r
                .get::<_, Option<String>>("registry")?
                .and_then(|raw| json_or_default(&raw, "skill origin")),
            files: r
                .get::<_, Option<String>>("registry_files")?
                .map_or_default(|raw| json_or_default(&raw, "skill files")),
            enabled: r.get("enabled")?,
            created_at: r.get("created_at")?,
        })
    }

    pub fn get_skill(&self, id: &str) -> AppResult<Skill> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM skills WHERE id = ?1",
                [id],
                Self::skill_from_row,
            )
            .optional()
        })?
        .ok_or_else(|| AppError::NotFound(format!("skill {id}")))
    }

    pub fn insert_registry_skill(
        &self,
        server_id: &str,
        repo: Option<&str>,
        name: &str,
        description: &str,
        origin: &RegistryRef,
        files: &[SkillFile],
    ) -> AppResult<Skill> {
        let id = new_id();
        let origin = serde_json::to_string(origin)?;
        let files = serde_json::to_string(files)?;
        self.with(|c| {
            c.execute(
                "INSERT INTO skills (id, server_id, repo, name, description, registry, registry_files, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8)",
                params![
                    id,
                    server_id,
                    non_empty(repo),
                    name,
                    description,
                    origin,
                    files,
                    now()
                ],
            )
        })?;
        self.get_skill(&id)
    }

    pub fn replace_registry_snapshot(
        &self,
        id: &str,
        origin: &RegistryRef,
        files: &[SkillFile],
    ) -> AppResult<Skill> {
        let origin = serde_json::to_string(origin)?;
        let files = serde_json::to_string(files)?;
        self.with(|c| {
            c.execute(
                "UPDATE skills SET registry = ?2, registry_files = ?3 WHERE id = ?1",
                params![id, origin, files],
            )
        })?;
        self.get_skill(id)
    }

    pub fn list_skills(&self, server_id: &str) -> AppResult<Vec<Skill>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT * FROM skills WHERE server_id = ?1 ORDER BY repo IS NOT NULL, repo, name",
            )?;
            let rows = stmt.query_map([server_id], Self::skill_from_row)?;
            rows.collect()
        })
    }

    /// Enabled server-wide skills plus enabled skills scoped to `repo`.
    pub fn skills_for_review(&self, server_id: &str, repo: &str) -> AppResult<Vec<Skill>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT * FROM skills WHERE server_id = ?1 AND enabled = 1
                 AND (repo IS NULL OR repo = ?2) ORDER BY name",
            )?;
            let rows = stmt.query_map(params![server_id, repo], Self::skill_from_row)?;
            rows.collect()
        })
    }

    pub fn upsert_skill(&self, id: Option<&str>, input: &SkillInput) -> AppResult<Skill> {
        let id = id.map_or_else(new_id, str::to_string);
        let repo = non_empty(input.repo.as_deref());
        self.with(|c| {
            c.execute(
                "INSERT INTO skills (id, server_id, repo, name, description, path, content, enabled, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET repo = excluded.repo, name = excluded.name,
                   description = excluded.description, path = excluded.path,
                   content = excluded.content, enabled = excluded.enabled",
                params![
                    id,
                    input.server_id,
                    repo,
                    input.name.trim(),
                    input.description.trim(),
                    input.path,
                    input.content,
                    input.enabled,
                    now()
                ],
            )
        })?;
        self.get_skill(&id)
    }

    pub fn delete_skill(&self, id: &str) -> AppResult<()> {
        self.with(|c| c.execute("DELETE FROM skills WHERE id = ?1", [id]))?;
        Ok(())
    }

    // ---- ticket sources --------------------------------------------------

    fn ticket_source_from_row(r: &Row) -> rusqlite::Result<TicketSource> {
        let kind: String = r.get("kind")?;
        Ok(TicketSource {
            id: r.get("id")?,
            kind: parsed_or(
                TicketSourceKind::parse(&kind),
                TicketSourceKind::JiraCloud,
                "ticket source kind",
                &kind,
            ),
            name: r.get("name")?,
            base_url: r.get("base_url")?,
            email: r.get("email")?,
            mcp_server: r.get("mcp_server")?,
            mcp_tools: r.get("mcp_tools")?,
            model: r.get("model")?,
            extra_fields: r.get("extra_fields")?,
            username: r.get("username")?,
            created_at: r.get("created_at")?,
        })
    }

    pub fn list_ticket_sources(&self) -> AppResult<Vec<TicketSource>> {
        self.with(|c| {
            let mut stmt =
                c.prepare("SELECT * FROM ticket_sources ORDER BY name COLLATE NOCASE")?;
            let rows = stmt.query_map([], Self::ticket_source_from_row)?;
            rows.collect()
        })
    }

    pub fn get_ticket_source(&self, id: &str) -> AppResult<TicketSource> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM ticket_sources WHERE id = ?1",
                [id],
                Self::ticket_source_from_row,
            )
            .optional()
        })?
        .ok_or_else(|| AppError::NotFound(format!("ticket source {id}")))
    }

    /// Inserts (`id` = None) or updates a ticket source. Never stores a token.
    pub fn upsert_ticket_source(
        &self,
        id: Option<&str>,
        input: &TicketSourceInput,
        username: Option<&str>,
    ) -> AppResult<TicketSource> {
        let id = id.map_or_else(new_id, str::to_string);
        self.with(|c| {
            c.execute(
                "INSERT INTO ticket_sources (id, kind, name, base_url, email, mcp_server, mcp_tools,
                   model, extra_fields, username, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, name = excluded.name,
                   base_url = excluded.base_url, email = excluded.email,
                   mcp_server = excluded.mcp_server, mcp_tools = excluded.mcp_tools,
                   model = excluded.model, extra_fields = excluded.extra_fields,
                   username = excluded.username",
                params![
                    id,
                    input.kind.as_str(),
                    input.name.trim(),
                    normalize_base_url(&input.base_url),
                    non_empty(input.email.as_deref()),
                    non_empty(input.mcp_server.as_deref()),
                    non_empty(input.mcp_tools.as_deref()),
                    non_empty(input.model.as_deref()),
                    non_empty(input.extra_fields.as_deref()),
                    username,
                    now()
                ],
            )
        })?;
        self.get_ticket_source(&id)
    }

    pub fn delete_ticket_source(&self, id: &str) -> AppResult<()> {
        self.with(|c| c.execute("DELETE FROM ticket_sources WHERE id = ?1", [id]))?;
        Ok(())
    }

    // ---- tracked PRs -----------------------------------------------------

    fn tracked_from_row(r: &Row) -> rusqlite::Result<TrackedPr> {
        let verdict: Option<String> = r.get("last_verdict")?;
        Ok(TrackedPr {
            server_id: r.get("server_id")?,
            repo: r.get("repo")?,
            project_id: r.get("project_id")?,
            number: r.get("number")?,
            title: r.get("title")?,
            author: r.get("author")?,
            web_url: r.get("web_url")?,
            last_seen_head_sha: r.get("last_seen_head_sha")?,
            last_reviewed_sha: r.get("last_reviewed_sha")?,
            last_verdict: verdict.as_deref().and_then(Verdict::parse),
            has_new_changes: r.get("has_new_changes")?,
            active: r.get("active")?,
            updated_at: r.get("updated_at")?,
        })
    }

    /// Start tracking a PR (or refresh its metadata) when it gets reviewed.
    pub fn track_pr(&self, pr: &PullRequest) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO tracked_prs (server_id, repo, number, project_id, title, author, web_url,
                   last_seen_head_sha, has_new_changes, active, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 1, ?9)
                 ON CONFLICT(server_id, repo, number) DO UPDATE SET project_id = excluded.project_id,
                   title = excluded.title, author = excluded.author, web_url = excluded.web_url,
                   last_seen_head_sha = excluded.last_seen_head_sha, active = 1,
                   updated_at = excluded.updated_at",
                params![
                    pr.server_id,
                    pr.repo,
                    pr.number,
                    pr.project_id,
                    pr.title,
                    pr.author,
                    pr.web_url,
                    pr.head_sha,
                    now()
                ],
            )
        })?;
        Ok(())
    }

    pub fn get_tracked(
        &self,
        server_id: &str,
        repo: &str,
        number: u64,
    ) -> AppResult<Option<TrackedPr>> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM tracked_prs WHERE server_id = ?1 AND repo = ?2 AND number = ?3",
                params![server_id, repo, number],
                Self::tracked_from_row,
            )
            .optional()
        })
    }

    /// The PRs still being watched, most recently updated first.
    pub fn list_tracked(&self) -> AppResult<Vec<TrackedPr>> {
        self.with(|c| {
            let mut stmt =
                c.prepare("SELECT * FROM tracked_prs WHERE active = 1 ORDER BY updated_at DESC")?;
            let rows = stmt.query_map([], Self::tracked_from_row)?;
            rows.collect()
        })
    }

    pub fn set_tracked_head(
        &self,
        server_id: &str,
        repo: &str,
        number: u64,
        head_sha: &str,
        has_new_changes: bool,
    ) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "UPDATE tracked_prs SET last_seen_head_sha = ?4, has_new_changes = ?5, updated_at = ?6
                 WHERE server_id = ?1 AND repo = ?2 AND number = ?3",
                params![server_id, repo, number, head_sha, has_new_changes, now()],
            )
        })?;
        Ok(())
    }

    pub fn set_tracked_reviewed(
        &self,
        server_id: &str,
        repo: &str,
        number: u64,
        reviewed_sha: &str,
        verdict: Option<Verdict>,
    ) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "UPDATE tracked_prs SET last_reviewed_sha = ?4, last_verdict = ?5,
                   has_new_changes = (last_seen_head_sha IS NOT NULL AND last_seen_head_sha != ?4),
                   updated_at = ?6
                 WHERE server_id = ?1 AND repo = ?2 AND number = ?3",
                params![
                    server_id,
                    repo,
                    number,
                    reviewed_sha,
                    verdict.map(Verdict::as_str),
                    now()
                ],
            )
        })?;
        Ok(())
    }

    pub fn set_tracked_active(
        &self,
        server_id: &str,
        repo: &str,
        number: u64,
        active: bool,
    ) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "UPDATE tracked_prs SET active = ?4, updated_at = ?5
                 WHERE server_id = ?1 AND repo = ?2 AND number = ?3",
                params![server_id, repo, number, active, now()],
            )
        })?;
        Ok(())
    }

    pub fn untrack(&self, server_id: &str, repo: &str, number: u64) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "DELETE FROM tracked_prs WHERE server_id = ?1 AND repo = ?2 AND number = ?3",
                params![server_id, repo, number],
            )
        })?;
        Ok(())
    }

    // ---- reviews ---------------------------------------------------------

    fn review_from_row(r: &Row) -> rusqlite::Result<Review> {
        let status: String = r.get("status")?;
        let trigger: String = r.get("trigger")?;
        let verdict: Option<String> = r.get("verdict")?;
        Ok(Review {
            id: r.get("id")?,
            server_id: r.get("server_id")?,
            repo: r.get("repo")?,
            project_id: r.get("project_id")?,
            number: r.get("number")?,
            pr_title: r.get("pr_title")?,
            head_sha: r.get("head_sha")?,
            base_sha: r.get("base_sha")?,
            status: ReviewStatus::parse(&status),
            trigger: parsed_or(
                ReviewTrigger::parse(&trigger),
                ReviewTrigger::Manual,
                "review trigger",
                &trigger,
            ),
            session_id: r.get("session_id")?,
            verdict: verdict.as_deref().and_then(Verdict::parse),
            summary: r.get("summary")?,
            cost_usd: r.get("cost_usd")?,
            error: r.get("error")?,
            worktree_path: r.get("worktree_path")?,
            approval_posted: r.get("approval_posted")?,
            created_at: r.get("created_at")?,
            finished_at: r.get("finished_at")?,
            tickets: r
                .get::<_, Option<String>>("tickets")?
                .map_or_else(Vec::new, |t| json_or_default(&t, "review tickets")),
        })
    }

    pub fn insert_review(&self, pr: &PullRequest, trigger: ReviewTrigger) -> AppResult<Review> {
        let id = new_id();
        self.with(|c| {
            c.execute(
                "INSERT INTO reviews (id, server_id, repo, project_id, number, pr_title, head_sha, base_sha,
                   status, trigger, approval_posted, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'queued', ?9, 0, ?10)",
                params![
                    id,
                    pr.server_id,
                    pr.repo,
                    pr.project_id,
                    pr.number,
                    pr.title,
                    pr.head_sha,
                    pr.base_sha,
                    trigger.as_str(),
                    now()
                ],
            )
        })?;
        self.get_review(&id)
    }

    pub fn get_review(&self, id: &str) -> AppResult<Review> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM reviews WHERE id = ?1",
                [id],
                Self::review_from_row,
            )
            .optional()
        })?
        .ok_or_else(|| AppError::NotFound(format!("review {id}")))
    }

    pub fn list_reviews_for_pr(
        &self,
        server_id: &str,
        repo: &str,
        number: u64,
    ) -> AppResult<Vec<Review>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT * FROM reviews WHERE server_id = ?1 AND repo = ?2 AND number = ?3
                 ORDER BY created_at DESC",
            )?;
            let rows = stmt.query_map(params![server_id, repo, number], Self::review_from_row)?;
            rows.collect()
        })
    }

    /// The newest review of a PR, whatever its status.
    pub fn latest_review(
        &self,
        server_id: &str,
        repo: &str,
        number: u64,
    ) -> AppResult<Option<Review>> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM reviews WHERE server_id = ?1 AND repo = ?2 AND number = ?3
                 ORDER BY created_at DESC LIMIT 1",
                params![server_id, repo, number],
                Self::review_from_row,
            )
            .optional()
        })
    }

    pub fn list_recent_reviews(&self, limit: u32) -> AppResult<Vec<Review>> {
        self.with(|c| {
            let mut stmt = c.prepare("SELECT * FROM reviews ORDER BY created_at DESC LIMIT ?1")?;
            let rows = stmt.query_map([limit], Self::review_from_row)?;
            rows.collect()
        })
    }

    /// The newest finished review for a PR, used for incremental re-reviews.
    pub fn last_done_review(
        &self,
        server_id: &str,
        repo: &str,
        number: u64,
    ) -> AppResult<Option<Review>> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM reviews WHERE server_id = ?1 AND repo = ?2 AND number = ?3
                 AND status = 'done' ORDER BY created_at DESC LIMIT 1",
                params![server_id, repo, number],
                Self::review_from_row,
            )
            .optional()
        })
    }

    pub fn set_review_status(
        &self,
        id: &str,
        status: ReviewStatus,
        error: Option<&str>,
    ) -> AppResult<()> {
        let finished = status.is_finished().then(now);
        self.with(|c| {
            c.execute(
                "UPDATE reviews SET status = ?2, error = COALESCE(?3, error),
                   finished_at = COALESCE(?4, finished_at) WHERE id = ?1",
                params![id, status.as_str(), error, finished],
            )
        })?;
        Ok(())
    }

    pub fn set_review_session(&self, id: &str, session_id: &str) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "UPDATE reviews SET session_id = ?2 WHERE id = ?1",
                params![id, session_id],
            )
        })?;
        Ok(())
    }

    pub fn set_review_base(&self, id: &str, base_sha: &str) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "UPDATE reviews SET base_sha = ?2 WHERE id = ?1",
                params![id, base_sha],
            )
        })?;
        Ok(())
    }

    pub fn set_review_worktree(&self, id: &str, path: Option<&str>) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "UPDATE reviews SET worktree_path = ?2 WHERE id = ?1",
                params![id, path],
            )
        })?;
        Ok(())
    }

    /// Stores the outcome and findings of a successful run in one transaction.
    pub fn complete_review(
        &self,
        id: &str,
        verdict: Verdict,
        summary: &str,
        cost_usd: Option<f64>,
        findings: &[Finding],
        files: &[ReviewFile],
    ) -> AppResult<()> {
        let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE reviews SET status = 'done', verdict = ?2, summary = ?3, cost_usd = ?4,
               finished_at = ?5, error = NULL WHERE id = ?1",
            params![id, verdict.as_str(), summary, cost_usd, now()],
        )?;
        tx.execute("DELETE FROM findings WHERE review_id = ?1", [id])?;
        for f in findings {
            tx.execute(
                "INSERT INTO findings (id, review_id, position, severity, category, title, file,
                   line_start, line_end, side, explanation, proposed_comment, suggestion, in_diff,
                   diff_excerpt, selected)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                params![
                    f.id,
                    id,
                    f.position,
                    f.severity.as_str(),
                    f.category,
                    f.title,
                    f.file,
                    f.line_start,
                    f.line_end,
                    f.side.as_str(),
                    f.explanation,
                    f.proposed_comment,
                    f.suggestion,
                    f.in_diff,
                    f.diff_excerpt,
                    f.selected
                ],
            )?;
        }
        tx.execute("DELETE FROM review_files WHERE review_id = ?1", [id])?;
        for (position, f) in files.iter().enumerate() {
            tx.execute(
                "INSERT INTO review_files (review_id, position, path, reason, focus_lines, note,
                   content, diff, diff_truncated)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    id,
                    position,
                    f.meta.path,
                    f.meta.reason,
                    json_col(&f.meta.focus_lines)?,
                    f.meta.note.map(FileNote::as_str),
                    f.content.content,
                    json_col(&f.content.diff)?,
                    f.content.diff_truncated,
                ],
            )?;
        }
        // Only the latest review of a PR keeps file code; older snapshots would otherwise pile up
        // with every auto-review. Their reasons stay so the review history still reads well.
        tx.execute(
            "UPDATE review_files SET content = NULL, diff = '[]', diff_truncated = 0, note = 'pruned'
             WHERE (note IS NULL OR note != 'pruned') AND review_id IN (
               SELECT o.id FROM reviews o JOIN reviews c ON c.id = ?1
               WHERE o.server_id = c.server_id AND o.repo = c.repo AND o.number = c.number
                 AND o.id != c.id AND o.created_at <= c.created_at)",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_review_tickets(&self, id: &str, tickets: &[TicketRef]) -> AppResult<()> {
        let raw = (!tickets.is_empty())
            .then(|| serde_json::to_string(tickets))
            .transpose()?;
        self.with(|c| {
            c.execute(
                "UPDATE reviews SET tickets = ?2 WHERE id = ?1",
                params![id, raw],
            )
        })?;
        Ok(())
    }

    pub fn set_approval_posted(&self, id: &str) -> AppResult<()> {
        self.with(|c| c.execute("UPDATE reviews SET approval_posted = 1 WHERE id = ?1", [id]))?;
        Ok(())
    }

    /// Reviews interrupted by an app exit can never finish; mark them failed on startup.
    pub fn fail_interrupted_reviews(&self) -> AppResult<usize> {
        self.with(|c| {
            c.execute(
                "UPDATE reviews SET status = 'failed', error = 'Interrupted: the app was closed during the review',
                   finished_at = ?1 WHERE status IN ('queued', 'running')",
                [now()],
            )
        })
    }

    // ---- critical files --------------------------------------------------

    /// The files the reviewer recommends reading by hand, without their code.
    pub fn list_review_files(&self, review_id: &str) -> AppResult<Vec<CriticalFile>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT path, reason, focus_lines, note FROM review_files
                 WHERE review_id = ?1 ORDER BY position",
            )?;
            let rows = stmt.query_map([review_id], |r| {
                let focus: String = r.get("focus_lines")?;
                let note: Option<String> = r.get("note")?;
                Ok(CriticalFile {
                    path: r.get("path")?,
                    reason: r.get("reason")?,
                    focus_lines: json_or_default(&focus, "focus lines"),
                    note: note.as_deref().and_then(FileNote::parse),
                })
            })?;
            rows.collect()
        })
    }

    pub fn get_review_file(&self, review_id: &str, path: &str) -> AppResult<CriticalFileContent> {
        self.with(|c| {
            c.query_row(
                "SELECT content, diff, diff_truncated FROM review_files
                 WHERE review_id = ?1 AND path = ?2",
                params![review_id, path],
                |r| {
                    let diff: String = r.get("diff")?;
                    Ok(CriticalFileContent {
                        content: r.get("content")?,
                        diff: json_or_default(&diff, "critical file diff"),
                        diff_truncated: r.get("diff_truncated")?,
                    })
                },
            )
            .optional()
        })?
        .ok_or_else(|| AppError::NotFound(format!("file {path} of review {review_id}")))
    }

    // ---- findings --------------------------------------------------------

    fn finding_from_row(r: &Row) -> rusqlite::Result<Finding> {
        let severity: String = r.get("severity")?;
        let side: String = r.get("side")?;
        Ok(Finding {
            id: r.get("id")?,
            review_id: r.get("review_id")?,
            position: r.get("position")?,
            severity: parsed_or(
                Severity::parse(&severity),
                Severity::Low,
                "severity",
                &severity,
            ),
            category: r.get("category")?,
            title: r.get("title")?,
            file: r.get("file")?,
            line_start: r.get("line_start")?,
            line_end: r.get("line_end")?,
            side: parsed_or(Side::parse(&side), Side::Right, "side", &side),
            explanation: r.get("explanation")?,
            proposed_comment: r.get("proposed_comment")?,
            suggestion: r.get("suggestion")?,
            in_diff: r.get("in_diff")?,
            diff_excerpt: r.get("diff_excerpt")?,
            selected: r.get("selected")?,
            posted_at: r.get("posted_at")?,
            posted_ref: r.get("posted_ref")?,
            source: {
                let source: String = r.get("source")?;
                parsed_or(
                    FindingSource::parse(&source),
                    FindingSource::Reviewer,
                    "finding source",
                    &source,
                )
            },
        })
    }

    pub fn list_findings(&self, review_id: &str) -> AppResult<Vec<Finding>> {
        self.with(|c| {
            let mut stmt =
                c.prepare("SELECT * FROM findings WHERE review_id = ?1 ORDER BY position")?;
            let rows = stmt.query_map([review_id], Self::finding_from_row)?;
            rows.collect()
        })
    }

    pub fn get_finding(&self, id: &str) -> AppResult<Finding> {
        self.with(|c| {
            c.query_row(
                "SELECT * FROM findings WHERE id = ?1",
                [id],
                Self::finding_from_row,
            )
            .optional()
        })?
        .ok_or_else(|| AppError::NotFound(format!("finding {id}")))
    }

    pub fn update_finding(
        &self,
        id: &str,
        selected: bool,
        proposed_comment: &str,
    ) -> AppResult<Finding> {
        self.with(|c| {
            c.execute(
                "UPDATE findings SET selected = ?2, proposed_comment = ?3 WHERE id = ?1",
                params![id, selected, proposed_comment],
            )
        })?;
        self.get_finding(id)
    }

    /// Stores a comment the user wrote on a critical file. It keeps the severity order: it goes
    /// after every finding of the same or a higher severity, and the rest move down one place.
    pub fn insert_user_finding(&self, f: &Finding) -> AppResult<Finding> {
        // Scoped so the connection lock is released before `get_finding` takes it again.
        {
            let mut conn = self.conn.lock().unwrap_or_else(PoisonError::into_inner);
            let tx = conn.transaction()?;
            let ranked: Vec<(u32, Severity)> = {
                let mut stmt = tx.prepare(
                    "SELECT position, severity FROM findings WHERE review_id = ?1 ORDER BY position",
                )?;
                stmt.query_map([&f.review_id], |r| {
                    let severity: String = r.get(1)?;
                    Ok((
                        r.get(0)?,
                        parsed_or(
                            Severity::parse(&severity),
                            Severity::Low,
                            "severity",
                            &severity,
                        ),
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?
            };
            let position = ranked
                .iter()
                .filter(|(_, severity)| *severity <= f.severity)
                .map(|(p, _)| p + 1)
                .max()
                .unwrap_or(0);
            tx.execute(
                "UPDATE findings SET position = position + 1 WHERE review_id = ?1 AND position >= ?2",
                params![f.review_id, position],
            )?;
            tx.execute(
                "INSERT INTO findings (id, review_id, position, severity, category, title, file,
                   line_start, line_end, side, explanation, proposed_comment, suggestion, in_diff,
                   diff_excerpt, selected, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, '', ?11, NULL, ?12, NULL, ?13,
                   'user')",
                params![
                    f.id,
                    f.review_id,
                    position,
                    f.severity.as_str(),
                    f.category,
                    f.title,
                    f.file,
                    f.line_start,
                    f.line_end,
                    f.side.as_str(),
                    f.proposed_comment,
                    f.in_diff,
                    f.selected,
                ],
            )?;
            tx.commit()?;
        }
        self.get_finding(&f.id)
    }

    /// Deletes a comment the user wrote, unless it was posted already.
    pub fn delete_user_finding(&self, id: &str) -> AppResult<()> {
        let removed = self.with(|c| {
            c.execute(
                "DELETE FROM findings WHERE id = ?1 AND source = 'user' AND posted_at IS NULL",
                [id],
            )
        })?;
        if removed == 0 {
            return Err(AppError::invalid(
                "only your own comments that were not posted yet can be deleted",
            ));
        }
        Ok(())
    }

    pub fn set_finding_title(&self, id: &str, title: &str) -> AppResult<Finding> {
        self.with(|c| {
            c.execute(
                "UPDATE findings SET title = ?2 WHERE id = ?1",
                params![id, title],
            )
        })?;
        self.get_finding(id)
    }

    pub fn mark_finding_posted(&self, id: &str, posted_ref: Option<&str>) -> AppResult<()> {
        self.with(|c| {
            c.execute(
                "UPDATE findings SET posted_at = ?2, posted_ref = ?3 WHERE id = ?1",
                params![id, now(), posted_ref],
            )
        })?;
        Ok(())
    }
}

/// Rows are written by this app, so stored JSON that does not parse means a corrupt row or a
/// newer app version. Reads fall back to the default so the app keeps working, but log it.
fn json_or_default<T: serde::de::DeserializeOwned + Default>(raw: &str, what: &str) -> T {
    serde_json::from_str(raw).unwrap_or_else(|e| {
        tracing::warn!("ignoring unreadable stored {what}: {e}");
        T::default()
    })
}

/// Like [`json_or_default`], for stored enum values.
fn parsed_or<T>(parsed: Option<T>, fallback: T, what: &str, raw: &str) -> T {
    parsed.unwrap_or_else(|| {
        tracing::warn!("unknown stored {what} {raw:?}, using the default");
        fallback
    })
}

fn json_col<T: serde::Serialize>(value: &T) -> rusqlite::Result<String> {
    serde_json::to_string(value).map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

/// Trims optional user input; blank counts as unset.
pub fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

pub fn normalize_base_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::models::{DiffLineKind, FileDiffLine, LineRange, PrState};

    fn server_input() -> ServerInput {
        ServerInput {
            kind: ProviderKind::Gitlab,
            name: "Corp GitLab".into(),
            base_url: "https://gitlab.corp/ ".into(),
            pr_scope: Some("  ".into()),
            token: None,
        }
    }

    fn sample_pr(server_id: &str) -> PullRequest {
        PullRequest {
            server_id: server_id.into(),
            repo: "team/app".into(),
            project_id: "42".into(),
            number: 7,
            title: "Add feature".into(),
            description: String::new(),
            author: "alice".into(),
            web_url: "https://gitlab.corp/team/app/-/merge_requests/7".into(),
            clone_url: None,
            head_sha: "aaa".into(),
            base_sha: Some("bbb".into()),
            start_sha: None,
            head_ref: "feature".into(),
            base_ref: "main".into(),
            draft: false,
            state: PrState::Open,
            updated_at: now(),
            review_requested: true,
            authored_by_me: false,
            reviewers: Vec::new(),
            approved: false,
        }
    }

    #[test]
    fn server_crud_normalizes_input() {
        let db = Db::open_in_memory().unwrap();
        let s = db.insert_server(&server_input()).unwrap();
        assert_eq!(s.base_url, "https://gitlab.corp");
        assert_eq!(s.pr_scope, None);
        db.set_server_settings(
            &s.id,
            &SettingsOverrides {
                skip_nits: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(db.get_server(&s.id).unwrap().settings.skip_nits, Some(true));
        db.delete_server(&s.id).unwrap();
        assert!(db.list_servers().unwrap().is_empty());
    }

    #[test]
    fn skills_for_review_merges_server_and_repo_scope() {
        let db = Db::open_in_memory().unwrap();
        let s = db.insert_server(&server_input()).unwrap();
        let mk = |repo: Option<&str>, name: &str, enabled: bool| SkillInput {
            server_id: s.id.clone(),
            repo: repo.map(Into::into),
            name: name.into(),
            description: String::new(),
            path: None,
            content: Some("# skill".into()),
            enabled,
        };
        db.upsert_skill(None, &mk(None, "server-wide", true))
            .unwrap();
        db.upsert_skill(None, &mk(Some("team/app"), "app-only", true))
            .unwrap();
        db.upsert_skill(None, &mk(Some("team/other"), "other", true))
            .unwrap();
        db.upsert_skill(None, &mk(None, "disabled", false)).unwrap();
        let names: Vec<_> = db
            .skills_for_review(&s.id, "team/app")
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, vec!["app-only", "server-wide"]);
    }

    #[test]
    fn only_the_latest_review_of_a_pr_keeps_file_code() {
        let db = Db::open_in_memory().unwrap();
        let s = db.insert_server(&server_input()).unwrap();
        let pr = sample_pr(&s.id);
        let other_pr = PullRequest {
            number: 8,
            ..sample_pr(&s.id)
        };
        let file = |path: &str| ReviewFile {
            meta: CriticalFile {
                path: path.into(),
                reason: "why".into(),
                focus_lines: Vec::new(),
                note: None,
            },
            content: CriticalFileContent {
                content: Some("code".into()),
                diff: vec![FileDiffLine {
                    kind: DiffLineKind::Added,
                    old: None,
                    new: Some(1),
                    text: "code".into(),
                }],
                diff_truncated: false,
            },
        };
        let complete = |pr: &PullRequest| {
            let r = db.insert_review(pr, ReviewTrigger::Auto).unwrap();
            db.complete_review(&r.id, Verdict::Comment, "s", None, &[], &[file("a.rs")])
                .unwrap();
            r.id
        };
        let first = complete(&pr);
        let other = complete(&other_pr);
        let second = complete(&pr);

        // The older review keeps the reason but loses the code.
        let old = db.list_review_files(&first).unwrap();
        assert_eq!(old[0].reason, "why");
        assert_eq!(old[0].note, Some(FileNote::Pruned));
        let old_content = db.get_review_file(&first, "a.rs").unwrap();
        assert_eq!(old_content.content, None);
        assert!(old_content.diff.is_empty());

        for id in [&second, &other] {
            assert_eq!(db.list_review_files(id).unwrap()[0].note, None);
            assert_eq!(
                db.get_review_file(id, "a.rs").unwrap().content.as_deref(),
                Some("code")
            );
        }
    }

    #[test]
    fn latest_review_is_the_newest_of_that_pr_whatever_its_status() {
        let db = Db::open_in_memory().unwrap();
        let s = db.insert_server(&server_input()).unwrap();
        let pr = sample_pr(&s.id);
        let done = db.insert_review(&pr, ReviewTrigger::Manual).unwrap();
        db.complete_review(&done.id, Verdict::Comment, "s", None, &[], &[])
            .unwrap();
        let queued = db.insert_review(&pr, ReviewTrigger::Auto).unwrap();
        db.insert_review(
            &PullRequest {
                number: 8,
                ..sample_pr(&s.id)
            },
            ReviewTrigger::Manual,
        )
        .unwrap();

        let latest = db.latest_review(&s.id, &pr.repo, pr.number).unwrap();
        assert_eq!(latest.map(|r| r.id), Some(queued.id));
    }

    #[test]
    fn latest_review_is_none_for_an_unreviewed_pr() {
        let db = Db::open_in_memory().unwrap();
        let s = db.insert_server(&server_input()).unwrap();
        assert!(db.latest_review(&s.id, "team/app", 7).unwrap().is_none());
    }

    #[test]
    fn user_findings_follow_the_reviewer_and_only_they_can_be_deleted() {
        let db = Db::open_in_memory().unwrap();
        let s = db.insert_server(&server_input()).unwrap();
        let review = db
            .insert_review(&sample_pr(&s.id), ReviewTrigger::Manual)
            .unwrap();
        let mut finding = Finding {
            id: new_id(),
            review_id: review.id.clone(),
            position: 0,
            severity: Severity::Low,
            category: "bug".into(),
            title: "t".into(),
            file: Some("a.rs".into()),
            line_start: Some(3),
            line_end: None,
            side: Side::Right,
            explanation: String::new(),
            proposed_comment: "c".into(),
            suggestion: None,
            in_diff: true,
            diff_excerpt: None,
            selected: true,
            posted_at: None,
            posted_ref: None,
            source: FindingSource::User,
        };
        // The reviewer's insert relies on the column default.
        db.complete_review(
            &review.id,
            Verdict::Comment,
            "",
            None,
            std::slice::from_ref(&finding),
            &[],
        )
        .unwrap();
        let reviewer = db.list_findings(&review.id).unwrap().remove(0);
        assert_eq!(reviewer.source, FindingSource::Reviewer);

        finding.id = new_id();
        finding.side = Side::Left;
        finding.line_end = Some(5);
        let mine = db.insert_user_finding(&finding).unwrap();
        assert_eq!(mine.source, FindingSource::User);
        assert_eq!(mine.position, 1);
        assert_eq!((mine.side, mine.line_end), (Side::Left, Some(5)));

        assert!(db.delete_user_finding(&reviewer.id).is_err());
        db.mark_finding_posted(&mine.id, None).unwrap();
        assert!(db.delete_user_finding(&mine.id).is_err());

        finding.id = new_id();
        let other = db.insert_user_finding(&finding).unwrap();
        assert_eq!(other.position, 2);
        db.delete_user_finding(&other.id).unwrap();
        assert_eq!(db.list_findings(&review.id).unwrap().len(), 2);

        // A critical comment goes before the low findings, keeping the severity order.
        finding.id = new_id();
        finding.severity = Severity::Critical;
        let critical = db.insert_user_finding(&finding).unwrap();
        assert_eq!(critical.position, 0);
        let order: Vec<_> = db
            .list_findings(&review.id)
            .unwrap()
            .into_iter()
            .map(|f| (f.id, f.position))
            .collect();
        assert_eq!(order, [(critical.id, 0), (reviewer.id, 1), (mine.id, 2)]);
    }

    #[test]
    fn review_lifecycle_updates_tracking() {
        let db = Db::open_in_memory().unwrap();
        let s = db.insert_server(&server_input()).unwrap();
        let pr = sample_pr(&s.id);
        db.track_pr(&pr).unwrap();
        let review = db.insert_review(&pr, ReviewTrigger::Manual).unwrap();
        assert_eq!(review.status, ReviewStatus::Queued);

        let finding = Finding {
            id: new_id(),
            review_id: review.id.clone(),
            position: 0,
            severity: Severity::High,
            category: "bug".into(),
            title: "t".into(),
            file: Some("a.rs".into()),
            line_start: Some(3),
            line_end: None,
            side: Side::Right,
            explanation: "e".into(),
            proposed_comment: "c".into(),
            suggestion: None,
            in_diff: true,
            diff_excerpt: None,
            selected: true,
            posted_at: None,
            posted_ref: None,
            source: FindingSource::Reviewer,
        };
        db.complete_review(
            &review.id,
            Verdict::RequestChanges,
            "sum",
            Some(0.5),
            &[finding],
            &[ReviewFile {
                meta: CriticalFile {
                    path: "src/a.rs".into(),
                    reason: "Locking order changed".into(),
                    focus_lines: vec![LineRange { start: 2, end: 5 }],
                    note: None,
                },
                content: CriticalFileContent {
                    content: Some("fn a() {}\n".into()),
                    diff: vec![FileDiffLine {
                        kind: DiffLineKind::Added,
                        old: None,
                        new: Some(1),
                        text: "fn a() {}".into(),
                    }],
                    diff_truncated: false,
                },
            }],
        )
        .unwrap();
        let files = db.list_review_files(&review.id).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].focus_lines, vec![LineRange { start: 2, end: 5 }]);
        let file = db.get_review_file(&review.id, "src/a.rs").unwrap();
        assert_eq!(file.content.as_deref(), Some("fn a() {}\n"));
        assert_eq!(file.diff[0].kind, DiffLineKind::Added);
        assert!(matches!(
            db.get_review_file(&review.id, "other.rs"),
            Err(AppError::NotFound(_))
        ));
        db.set_tracked_reviewed(&s.id, "team/app", 7, "aaa", Some(Verdict::RequestChanges))
            .unwrap();
        let t = db.get_tracked(&s.id, "team/app", 7).unwrap().unwrap();
        assert!(!t.has_new_changes);
        assert_eq!(t.last_verdict, Some(Verdict::RequestChanges));

        // A new push arrives.
        db.set_tracked_head(&s.id, "team/app", 7, "ccc", true)
            .unwrap();
        assert!(
            db.get_tracked(&s.id, "team/app", 7)
                .unwrap()
                .unwrap()
                .has_new_changes
        );

        let done = db.get_review(&review.id).unwrap();
        assert_eq!(done.status, ReviewStatus::Done);
        assert_eq!(db.list_findings(&review.id).unwrap().len(), 1);
        let last = db.last_done_review(&s.id, "team/app", 7).unwrap().unwrap();
        assert_eq!(last.id, review.id);
        assert!(last.tickets.is_empty());

        let refs = vec![TicketRef {
            key: "ABC-1".into(),
            url: Some("https://jira/browse/ABC-1".into()),
        }];
        db.set_review_tickets(&review.id, &refs).unwrap();
        assert_eq!(db.get_review(&review.id).unwrap().tickets, refs);
    }

    #[test]
    fn ticket_source_crud() {
        let db = Db::open_in_memory().unwrap();
        let input = TicketSourceInput {
            kind: TicketSourceKind::JiraCloud,
            name: " Acme Jira ".into(),
            base_url: "https://acme.atlassian.net/".into(),
            email: Some("me@acme.test".into()),
            mcp_server: Some("  ".into()),
            mcp_tools: None,
            model: None,
            extra_fields: Some("customfield_10035".into()),
            token: Some("must-not-be-stored".into()),
        };
        let s = db.upsert_ticket_source(None, &input, Some("Me")).unwrap();
        assert_eq!(s.name, "Acme Jira");
        assert_eq!(s.base_url, "https://acme.atlassian.net");
        assert_eq!(s.mcp_server, None);
        assert_eq!(s.username.as_deref(), Some("Me"));
        let mut edited = input;
        edited.name = "Renamed".into();
        db.upsert_ticket_source(Some(&s.id), &edited, None).unwrap();
        let all = db.list_ticket_sources().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "Renamed");
        db.delete_ticket_source(&s.id).unwrap();
        assert!(db.list_ticket_sources().unwrap().is_empty());
    }

    #[test]
    fn interrupted_reviews_fail_on_startup() {
        let db = Db::open_in_memory().unwrap();
        let s = db.insert_server(&server_input()).unwrap();
        let r = db
            .insert_review(&sample_pr(&s.id), ReviewTrigger::Auto)
            .unwrap();
        db.set_review_status(&r.id, ReviewStatus::Running, None)
            .unwrap();
        assert_eq!(db.fail_interrupted_reviews().unwrap(), 1);
        let r = db.get_review(&r.id).unwrap();
        assert_eq!(r.status, ReviewStatus::Failed);
        assert!(r.finished_at.is_some());
    }
}
