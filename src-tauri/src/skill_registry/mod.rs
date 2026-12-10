//! Searching and installing skills from skills.sh.
//!
//! Uses the two endpoints the `skills` CLI uses. They need no login and are undocumented, so
//! they can change. Only the search text and the chosen skill are sent, never anything about
//! the user's repositories.
//!
//! An installed skill is a fixed copy in the database. It only changes when the user previews
//! a newer version and accepts it.

mod snapshot;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

pub use snapshot::{
    MAX_DESCRIPTION_CHARS, MAX_NAME_CHARS, SKILL_MD, Snapshot, has_invisible, hides_text,
    is_safe_path, sanitize_line, split_frontmatter,
};

use crate::db::Db;
use crate::db::models::{RegistryRef, Skill, SkillFile};
use crate::error::{AppError, AppResult};
use crate::providers;

const NAME: &str = "skills.sh";
const BASE_URL: &str = "https://skills.sh";
const SEARCH_LIMIT: &str = "20";
const MIN_QUERY_CHARS: usize = 2;
/// Room for the largest accepted skill plus JSON escaping.
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryHit {
    /// GitHub `owner/repository`.
    pub source: String,
    pub slug: String,
    pub name: String,
    #[ts(type = "number")]
    pub installs: u64,
}

/// How a file differs from the installed copy.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum FileChange {
    Added,
    Changed,
    Removed,
    Unchanged,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryPreviewFile {
    pub path: String,
    /// For a removed file, the installed text.
    pub content: String,
    /// Only set when comparing with an installed skill.
    pub change: Option<FileChange>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryPreview {
    pub name: String,
    pub description: String,
    /// Passed back on install or update, so that exactly this version gets stored.
    pub digest: String,
    pub files: Vec<RegistryPreviewFile>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RegistryInstall {
    pub server_id: String,
    pub repo: Option<String>,
    pub source: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub digest: String,
}

/// `source` and `slug` end up in URLs, so both are checked on every use.
fn validate_ids(source: &str, slug: &str) -> AppResult<(String, String)> {
    let segment = |s: &str, extra: &str| {
        !s.is_empty()
            && s.len() <= 128
            && !s.starts_with('.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
    };
    match source.split_once('/') {
        Some((owner, repo))
            if segment(owner, "-_") && segment(repo, "-_.") && segment(slug, "-_.:") =>
        {
            Ok((owner.to_string(), repo.to_string()))
        }
        _ => Err(AppError::invalid(format!(
            "not a {NAME} skill: {source:?} {slug:?}"
        ))),
    }
}

pub struct SkillRegistry {
    client: reqwest::Client,
    base: String,
}

impl Default for SkillRegistry {
    fn default() -> Self {
        Self::new(BASE_URL)
    }
}

impl SkillRegistry {
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            client: providers::http_client(),
            base: base.into(),
        }
    }

    fn url(&self, segments: &[&str]) -> AppResult<reqwest::Url> {
        let invalid = || AppError::invalid(format!("the {NAME} URL is invalid"));
        let mut url = reqwest::Url::parse(&self.base).map_err(|_| invalid())?;
        url.path_segments_mut()
            .map_err(|()| invalid())?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    /// Sends a GET and reads at most [`MAX_RESPONSE_BYTES`] of JSON.
    async fn get_json(&self, request: reqwest::RequestBuilder) -> AppResult<Value> {
        let mut resp = providers::check(NAME, request.send().await?).await?;
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_RESPONSE_BYTES {
                return Err(AppError::invalid(format!(
                    "{NAME} sent more than this app accepts"
                )));
            }
        }
        Ok(serde_json::from_slice(&body)?)
    }

    /// Skills matching `query`, in the order skills.sh ranks them. Skills that don't come from
    /// a GitHub repository can't be downloaded and are left out.
    pub async fn search(&self, query: &str) -> AppResult<Vec<RegistryHit>> {
        let query = query.trim();
        if query.chars().count() < MIN_QUERY_CHARS {
            return Ok(Vec::new());
        }
        let url = self.url(&["api", "search"])?;
        let body = self
            .get_json(
                self.client
                    .get(url)
                    .query(&[("q", query), ("limit", SEARCH_LIMIT)]),
            )
            .await?;
        let skills = body["skills"]
            .as_array()
            .ok_or_else(|| AppError::invalid(format!("{NAME} sent an unexpected answer")))?;
        Ok(skills
            .iter()
            .filter_map(|s| {
                let source = s["source"].as_str()?;
                let slug = s["skillId"].as_str()?;
                validate_ids(source, slug).ok()?;
                let name = sanitize_line(s["name"].as_str().unwrap_or(slug), MAX_NAME_CHARS);
                Some(RegistryHit {
                    source: source.to_string(),
                    slug: slug.to_string(),
                    name,
                    installs: s["installs"].as_u64().unwrap_or(0),
                })
            })
            .collect())
    }

    /// Downloads and validates a skill.
    pub async fn fetch(&self, source: &str, slug: &str) -> AppResult<Snapshot> {
        let (owner, repo) = validate_ids(source, slug)?;
        let url = self.url(&["api", "download", &owner, &repo, slug])?;
        let body = self
            .get_json(self.client.get(url))
            .await
            .map_err(|e| match e {
                AppError::Api { status: 404, .. } => AppError::NotFound(format!(
                    "{NAME} has no downloadable copy of {source}/{slug}"
                )),
                other => other,
            })?;
        let unexpected = || AppError::invalid(format!("{NAME} sent an unexpected answer"));
        let files = body["files"]
            .as_array()
            .ok_or_else(unexpected)?
            .iter()
            .map(|f| {
                Some(SkillFile {
                    path: f["path"].as_str()?.to_string(),
                    content: f["contents"].as_str()?.to_string(),
                })
            })
            .collect::<Option<Vec<_>>>()
            .ok_or_else(unexpected)?;
        snapshot::build(files, slug)
    }
}

fn compare(installed: &[SkillFile], latest: &[SkillFile]) -> Vec<RegistryPreviewFile> {
    let file = |f: &SkillFile, change| RegistryPreviewFile {
        path: f.path.clone(),
        content: f.content.clone(),
        change: Some(change),
    };
    let mut files: Vec<_> = latest
        .iter()
        .map(
            |new| match installed.iter().find(|old| old.path == new.path) {
                None => file(new, FileChange::Added),
                Some(old) if old.content == new.content => file(new, FileChange::Unchanged),
                Some(_) => file(new, FileChange::Changed),
            },
        )
        .collect();
    files.extend(
        installed
            .iter()
            .filter(|old| !latest.iter().any(|new| new.path == old.path))
            .map(|old| file(old, FileChange::Removed)),
    );
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

fn to_preview(snapshot: Snapshot, files: Vec<RegistryPreviewFile>) -> RegistryPreview {
    RegistryPreview {
        name: snapshot.name,
        description: snapshot.description,
        digest: snapshot.digest,
        files,
        skipped: snapshot.skipped,
        warnings: snapshot.warnings,
    }
}

/// The current version of a skill.
pub async fn preview(
    registry: &SkillRegistry,
    source: &str,
    slug: &str,
) -> AppResult<RegistryPreview> {
    let mut latest = registry.fetch(source, slug).await?;
    let files = std::mem::take(&mut latest.files)
        .into_iter()
        .map(|f| RegistryPreviewFile {
            path: f.path,
            content: f.content,
            change: None,
        })
        .collect();
    Ok(to_preview(latest, files))
}

/// Where an installed skill came from, and its stored files.
fn installed_copy(db: &Db, skill_id: &str) -> AppResult<(RegistryRef, Vec<SkillFile>)> {
    let skill = db.get_skill(skill_id)?;
    let Some(origin) = skill.registry else {
        return Err(AppError::invalid(
            "this skill was not installed from skills.sh",
        ));
    };
    Ok((origin, skill.files))
}

/// The current version of an installed skill, compared with the stored copy.
pub async fn preview_update(
    db: &Db,
    registry: &SkillRegistry,
    skill_id: &str,
) -> AppResult<RegistryPreview> {
    let (origin, installed) = installed_copy(db, skill_id)?;
    let latest = registry.fetch(&origin.source, &origin.slug).await?;
    let files = compare(&installed, &latest.files);
    Ok(to_preview(latest, files))
}

/// Downloads again and refuses anything but the previewed version.
async fn fetch_previewed(
    registry: &SkillRegistry,
    source: &str,
    slug: &str,
    digest: &str,
) -> AppResult<Snapshot> {
    let snapshot = registry.fetch(source, slug).await?;
    if snapshot.digest != digest {
        return Err(AppError::invalid(
            "the skill changed since you previewed it; open the preview again",
        ));
    }
    Ok(snapshot)
}

pub async fn install(
    db: &Db,
    registry: &SkillRegistry,
    input: &RegistryInstall,
) -> AppResult<Skill> {
    let name = sanitize_line(&input.name, MAX_NAME_CHARS);
    if name.is_empty() {
        return Err(AppError::invalid("skill name is required"));
    }
    let snapshot = fetch_previewed(registry, &input.source, &input.slug, &input.digest).await?;
    db.insert_registry_skill(
        &input.server_id,
        input.repo.as_deref(),
        &name,
        &sanitize_line(&input.description, MAX_DESCRIPTION_CHARS),
        &RegistryRef {
            source: input.source.clone(),
            slug: input.slug.clone(),
            digest: snapshot.digest,
        },
        &snapshot.files,
    )
}

/// Replaces the installed copy. Name, description, repository and enabled stay as they are.
pub async fn update(
    db: &Db,
    registry: &SkillRegistry,
    skill_id: &str,
    digest: &str,
) -> AppResult<Skill> {
    let (mut origin, _) = installed_copy(db, skill_id)?;
    let snapshot = fetch_previewed(registry, &origin.source, &origin.slug, digest).await?;
    origin.digest = snapshot.digest;
    db.replace_registry_snapshot(skill_id, &origin, &snapshot.files)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::db::models::{ProviderKind, ServerInput};

    async fn serve(server: &MockServer, files: &[(&str, &str)]) {
        server.reset().await;
        let files: Vec<_> = files
            .iter()
            .map(|(p, c)| json!({"path": p, "contents": c}))
            .collect();
        Mock::given(method("GET"))
            .and(path("/api/download/acme/skills/review"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"files": files, "hash": "ignored"})),
            )
            .mount(server)
            .await;
    }

    fn db_with_server() -> (Db, String) {
        let db = Db::open_in_memory().unwrap();
        let server = db
            .insert_server(&ServerInput {
                kind: ProviderKind::Github,
                name: "gh".into(),
                base_url: "https://github.com".into(),
                token: None,
                pr_scope: None,
            })
            .unwrap();
        (db, server.id)
    }

    fn request(server_id: &str, digest: &str) -> RegistryInstall {
        RegistryInstall {
            server_id: server_id.into(),
            repo: Some("team/app".into()),
            source: "acme/skills".into(),
            slug: "review".into(),
            name: "Review".into(),
            description: "Use for reviews.\n---\nhooks: x".into(),
            digest: digest.into(),
        }
    }

    #[tokio::test]
    async fn search_keeps_only_downloadable_skills() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .and(query_param("q", "react"))
            .and(query_param("limit", "20"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"skills": [
                {"source": "acme/skills", "skillId": "react:ui", "name": "React\nUI", "installs": 7},
                {"source": "open.feishu.cn", "skillId": "lark", "name": "lark", "installs": 9},
                {"source": "acme/skills", "skillId": "..", "name": "bad", "installs": 1},
                {"source": "a/b/c", "skillId": "x", "name": "bad", "installs": 1},
            ]})))
            .expect(1)
            .mount(&server)
            .await;
        let registry = SkillRegistry::new(server.uri());
        let hits = registry.search("  react ").await.unwrap();
        assert_eq!(
            hits,
            [RegistryHit {
                source: "acme/skills".into(),
                slug: "react:ui".into(),
                name: "React UI".into(),
                installs: 7,
            }]
        );
        // Too short for skills.sh: nothing is sent.
        assert!(registry.search("r").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn fetch_rejects_ids_that_could_change_the_url() {
        let registry = SkillRegistry::new("http://127.0.0.1:1");
        for (source, slug) in [
            ("../..", "x"),
            ("acme/skills", "../x"),
            ("acme/skills", "a/b"),
            ("acme", "x"),
            ("acme/skills", "x?y=1"),
        ] {
            let err = registry.fetch(source, slug).await.unwrap_err();
            assert!(err.to_string().contains("not a skills.sh skill"), "{err}");
        }
    }

    #[tokio::test]
    async fn a_missing_or_oversized_download_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(path("/api/download/acme/skills/gone"))
            .respond_with(ResponseTemplate::new(404).set_body_json(json!({"error": "Not found"})))
            .mount(&server)
            .await;
        Mock::given(path("/api/download/acme/skills/huge"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("x".repeat(MAX_RESPONSE_BYTES + 1)),
            )
            .mount(&server)
            .await;
        let registry = SkillRegistry::new(server.uri());
        let gone = registry.fetch("acme/skills", "gone").await.unwrap_err();
        assert!(gone.to_string().contains("no downloadable copy"), "{gone}");
        let huge = registry.fetch("acme/skills", "huge").await.unwrap_err();
        assert!(
            huge.to_string().contains("more than this app accepts"),
            "{huge}"
        );
    }

    #[tokio::test]
    async fn installs_exactly_the_previewed_version_and_updates_on_request() {
        let server = MockServer::start().await;
        let registry = SkillRegistry::new(server.uri());
        let (db, server_id) = db_with_server();
        let v1 = [("SKILL.md", "one"), ("old.md", "old")];
        serve(&server, &v1).await;
        let seen = preview(&registry, "acme/skills", "review").await.unwrap();
        assert!(seen.files.iter().all(|f| f.change.is_none()));

        // The skill changes between preview and install.
        serve(&server, &[("SKILL.md", "something else")]).await;
        let err = install(&db, &registry, &request(&server_id, &seen.digest))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("changed since you previewed"));
        assert!(db.list_skills(&server_id).unwrap().is_empty());

        serve(&server, &v1).await;
        let skill = install(&db, &registry, &request(&server_id, &seen.digest))
            .await
            .unwrap();
        assert_eq!(skill.repo.as_deref(), Some("team/app"));
        assert_eq!(skill.description, "Use for reviews. - hooks: x");
        assert_eq!(skill.registry.as_ref().unwrap().digest, seen.digest);
        assert_eq!(skill.files.len(), 2);

        serve(&server, &[("SKILL.md", "two"), ("new.md", "new")]).await;
        let next = preview_update(&db, &registry, &skill.id).await.unwrap();
        let changes: Vec<_> = next
            .files
            .iter()
            .map(|f| (f.path.as_str(), f.change.unwrap()))
            .collect();
        assert_eq!(
            changes,
            [
                ("SKILL.md", FileChange::Changed),
                ("new.md", FileChange::Added),
                ("old.md", FileChange::Removed),
            ]
        );
        // Previewing alone changes nothing.
        assert_eq!(db.get_skill(&skill.id).unwrap().files, skill.files);

        assert!(
            update(&db, &registry, &skill.id, &seen.digest)
                .await
                .is_err()
        );
        let updated = update(&db, &registry, &skill.id, &next.digest)
            .await
            .unwrap();
        assert_eq!(updated.name, "Review");
        assert_eq!(updated.registry.unwrap().digest, next.digest);
        assert_eq!(updated.files[0].content, "two");
    }

    #[tokio::test]
    async fn a_failed_update_keeps_the_installed_copy() {
        let server = MockServer::start().await;
        let registry = SkillRegistry::new(server.uri());
        let (db, server_id) = db_with_server();
        serve(&server, &[("SKILL.md", "one")]).await;
        let seen = preview(&registry, "acme/skills", "review").await.unwrap();
        let skill = install(&db, &registry, &request(&server_id, &seen.digest))
            .await
            .unwrap();
        server.reset().await;
        assert!(
            update(&db, &registry, &skill.id, &seen.digest)
                .await
                .is_err()
        );
        assert_eq!(db.get_skill(&skill.id).unwrap().files, skill.files);
    }

    /// Against the live service, to notice when the undocumented API changes.
    /// `cargo test real_skills_sh -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "talks to skills.sh"]
    async fn real_skills_sh() {
        let registry = SkillRegistry::default();
        let mut checked = 0;
        for query in [
            "code review",
            "react",
            "rust",
            "security",
            "testing",
            "postgres",
        ] {
            let hits = registry.search(query).await.unwrap();
            assert!(!hits.is_empty(), "no results for {query}");
            for hit in hits.iter().take(8) {
                checked += 1;
                match registry.fetch(&hit.source, &hit.slug).await {
                    Ok(s) => println!(
                        "ok   {}/{}: {} files, skipped {:?}, {} warnings, description {} chars",
                        hit.source,
                        hit.slug,
                        s.files.len(),
                        s.skipped,
                        s.warnings.len(),
                        s.description.len()
                    ),
                    Err(e) => println!("FAIL {}/{}: {e}", hit.source, hit.slug),
                }
            }
        }
        println!("checked {checked}");
    }
}
