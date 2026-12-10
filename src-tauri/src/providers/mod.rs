pub mod github;
pub mod gitlab;

use std::fmt::Write as _;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::db::models::{
    PrComments, PrReviewer, ProviderKind, PullRequest, ReviewerState, Server, Side,
};
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PrFilter {
    /// Everything visible to the user within the server's scope.
    All,
    ReviewRequested,
    Authored,
    Involved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewEvent {
    Comment,
    RequestChanges,
    Approve,
}

#[derive(Debug, Clone)]
pub struct InlineComment {
    pub finding_id: String,
    pub path: String,
    pub old_path: String,
    pub line: u32,
    /// First line of a multi-line range on the same side, if any.
    pub start_line: Option<u32>,
    pub side: Side,
    pub new_line: Option<u32>,
    pub old_line: Option<u32>,
    pub body: String,
    pub suggestion: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReviewSubmission {
    pub event: ReviewEvent,
    pub body: String,
    pub inline: Vec<InlineComment>,
}

#[derive(Debug, Clone, Default)]
pub struct PostResult {
    /// finding id -> provider reference (comment URL or id).
    pub posted: Vec<(String, Option<String>)>,
    /// Inline comments the provider rejected; they were folded into the review body instead.
    pub folded: Vec<String>,
    pub review_url: Option<String>,
    /// Set when posting stopped partway. Everything in `posted` did reach the server and must
    /// be recorded, so a retry doesn't post it twice.
    pub error: Option<String>,
}

/// A markdown code fence that `content` can't close early: one backtick longer than the
/// longest backtick run inside it (minimum three).
pub fn fence_for(content: &str) -> String {
    let longest = content.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat((longest + 1).max(3))
}

#[async_trait]
pub trait GitProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    async fn current_user(&self) -> AppResult<String>;
    async fn list_open_prs(&self, filter: PrFilter) -> AppResult<Vec<PullRequest>>;
    /// Loads one PR. `project_id` is [`PullRequest::project_id`]: `owner/repo` on GitHub, the
    /// numeric project id on GitLab.
    async fn get_pr(&self, project_id: &str, number: u64) -> AppResult<PullRequest>;
    async fn post_review(
        &self,
        pr: &PullRequest,
        submission: &ReviewSubmission,
    ) -> AppResult<PostResult>;
    async fn approve(&self, pr: &PullRequest, body: &str) -> AppResult<()>;
    /// Who reviews a PR and whether it is approved. [`Self::get_pr`] leaves this out (it only
    /// knows the requested reviewers) because most callers don't need it;
    /// [`Self::list_open_prs`] includes it.
    async fn review_status(&self, pr: &PullRequest) -> AppResult<PrReviewInfo>;
    /// Everyone's comments on a PR, for display and the thread check. The text is
    /// author-controlled.
    async fn list_comments(&self, project_id: &str, number: u64) -> AppResult<PrComments>;
    /// Marks a thread of this PR resolved. `thread_id` is an id from [`Self::list_comments`];
    /// callers check first that the thread is one they may resolve.
    async fn resolve_thread(&self, project_id: &str, number: u64, thread_id: &str)
    -> AppResult<()>;
    /// Looks up a repository by its `owner/name` (or `group/sub/name`) path, in any case.
    async fn find_repo(&self, repo: &str) -> AppResult<RepoLocation>;
    /// `Authorization` header for git over HTTPS.
    fn git_auth_header(&self) -> String;
    /// The ref the forge publishes a PR's head under, so forks can be fetched from the base repo.
    fn pr_fetch_ref(&self, number: u64) -> String;
}

/// A repository, from [`GitProvider::find_repo`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoLocation {
    /// The path as the forge spells it, which is what [`PullRequest::repo`] holds.
    pub path: String,
    /// HTTPS clone URL. Taken from the forge, never built from the configured URL: the token
    /// is sent to it.
    pub clone_url: String,
}

/// Reviewers and approval of a PR, from [`GitProvider::review_status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrReviewInfo {
    pub reviewers: Vec<PrReviewer>,
    pub approved: bool,
}

impl PrReviewInfo {
    pub fn apply_to(self, pr: &mut PullRequest) {
        pr.reviewers = self.reviewers;
        pr.approved = self.approved;
    }
}

/// One entry per person, in first-seen order, keeping the strongest state (see
/// [`ReviewerState::rank`]). The PR author is left out: their own comments are no review.
pub fn merge_reviewers(
    author: &str,
    me: &str,
    entries: impl IntoIterator<Item = (String, ReviewerState)>,
) -> Vec<PrReviewer> {
    let mut out: Vec<PrReviewer> = Vec::new();
    for (login, state) in entries {
        if login.is_empty() || login.eq_ignore_ascii_case(author) {
            continue;
        }
        if let Some(r) = out
            .iter_mut()
            .find(|r| r.login.eq_ignore_ascii_case(&login))
        {
            if state.rank() > r.state.rank() {
                r.state = state;
            }
        } else {
            out.push(PrReviewer {
                is_me: !me.is_empty() && login.eq_ignore_ascii_case(me),
                login,
                state,
            });
        }
    }
    out
}

pub fn basic_auth_header(user: &str, token: &str) -> String {
    let creds = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{token}"));
    format!("Authorization: Basic {creds}")
}

/// Builds the HTTP client for one provider or ticket source.
///
/// Deliberately not a shared static: a pooled connection is bound to the tokio runtime that
/// opened it, and tests run each case on its own runtime.
///
/// # Panics
/// If the TLS backend can't initialise.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("pr-helper/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(60))
        .build()
        // Only fails when the TLS backend can't initialise, which no request could recover from.
        .expect("the HTTP client can be built")
}

/// The provider client for a server. A username known from an earlier login saves a lookup.
pub fn make_provider(server: &Server, token: String) -> Arc<dyn GitProvider> {
    let client = http_client();
    let username = server.username.clone();
    match server.kind {
        ProviderKind::Github => Arc::new(github::GitHub::new(server, token, username, client)),
        ProviderKind::Gitlab => Arc::new(gitlab::GitLab::new(server, token, username, client)),
    }
}

/// Turn a non-2xx response into an error with the provider's message.
pub async fn check(
    provider: &'static str,
    resp: reqwest::Response,
) -> AppResult<reqwest::Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let message = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            let m = v.get("message").or_else(|| v.get("error"))?;
            let mut text = m.as_str().map_or_else(|| m.to_string(), str::to_owned);
            if let Some(errors) = v.get("errors") {
                let _ = write!(text, " {errors}");
            }
            Some(text)
        })
        .unwrap_or_else(|| body.chars().take(500).collect());
    Err(AppError::Api {
        provider,
        status: status.as_u16(),
        message,
    })
}

/// Markdown block appended under a heading when a comment can't be attached inline.
pub fn fold_comment(c: &InlineComment) -> String {
    let mut s = format!("**{}:{}**\n\n{}", c.path, c.line, c.body);
    if let Some(sugg) = &c.suggestion {
        let fence = fence_for(sugg);
        let _ = write!(s, "\n\n{fence}\n{sugg}\n{fence}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_reviewers_dedupes_and_drops_the_author() {
        let r = merge_reviewers(
            "alice",
            "me",
            [
                ("bob".to_string(), ReviewerState::Requested),
                ("Alice".to_string(), ReviewerState::Approved),
                ("me".to_string(), ReviewerState::Requested),
                ("Bob".to_string(), ReviewerState::Approved),
                ("carol".to_string(), ReviewerState::ChangesRequested),
                ("carol".to_string(), ReviewerState::Commented),
                (String::new(), ReviewerState::Commented),
            ],
        );
        assert_eq!(
            r,
            vec![
                PrReviewer {
                    login: "bob".into(),
                    state: ReviewerState::Approved,
                    is_me: false
                },
                PrReviewer {
                    login: "me".into(),
                    state: ReviewerState::Requested,
                    is_me: true
                },
                PrReviewer {
                    login: "carol".into(),
                    state: ReviewerState::ChangesRequested,
                    is_me: false
                },
            ]
        );
        assert!(!merge_reviewers("a", "", [("b".to_string(), ReviewerState::Requested)])[0].is_me);
    }
}
