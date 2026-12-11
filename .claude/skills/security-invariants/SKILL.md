---
name: security-invariants
description: Security invariants of PR Helper. API tokens live only in the OS keychain (never in SQLite, logs, files or git config), and the Claude reviewer runs locked down against untrusted PR checkouts. Use when touching secrets.rs, server saving, providers' auth, git/repo_cache.rs, review/runner.rs, review/pipeline.rs, or anything that spawns processes or stores credentials.
---

# Security invariants

## Tokens: keychain only

- Tokens are stored via the `SecretStore` trait (`src-tauri/src/secrets.rs`). In the app that is `KeyringStore`: `keyring` v3 with `apple-native` (macOS Keychain). The service is `dev.jostweyers.prhelper` and the account is the server id.
- The database has **no** token column. `ServerInput.token` is transient and only flows through `Service::save_server` (`service.rs`), which:
  - verifies the token with the provider (`current_user`) **before** saving;
  - writes the token to the keychain;
  - rolls back a new server row if the keychain write fails;
  - keeps the stored token when the user edits a server without entering a new one.
- Hashing is not an option: the app must send the real token to the APIs. Encrypt-at-rest = keychain.
- Never log tokens, put them in error messages, persist them in app config, or return them to the frontend. There is intentionally no "get token" command.
- `delete_server` also deletes the keychain entry.
- Git over HTTPS gets the token per process through `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_0=http.extraHeader`/`GIT_CONFIG_VALUE_0` env vars (`RepoCache::cmd`). It is never in the remote URL, `.git/config` or argv (visible in `ps`).
- Guard tests (keep them passing):
  - `tokens_live_in_the_secret_store_never_in_the_database` scans the raw SQLite files, including WAL.
  - `a_failed_keychain_write_does_not_leave_a_server_behind`.
  - `keychain_roundtrip` (ignored; run on macOS with `cargo test keychain_roundtrip -- --ignored`).
- If the `keyring` features ever change, make sure macOS still uses `apple-native`. Without a platform feature, keyring 3 silently falls back to an in-memory mock store.

## Reviewer isolation

The worktree contains PR author-controlled files. `RunRequest::args()` in `review/runner.rs` **must** keep:

- `--setting-sources user`. Without it, a PR's `.claude/settings.json` hooks execute on the user's machine. This was verified experimentally.
- `--strict-mcp-config`, so the PR can't add MCP servers.
- `--tools Read Grep Glob Skill`, with `--allowed-tools Skill` only. An allow rule for `Read`, `Grep` or `Glob` lets the reviewer read any file on the machine (verified); without one the CLI permits the working directory and the `--add-dir` directories (context and plugin dir), with symlinks resolved. `real_claude_reviewer_reads_only_its_own_folders` checks this. The user's own allow rules and `additionalDirectories` still apply, because of `--setting-sources user`. There is no Bash, no Edit/Write and no web access. The reviewer gets the diff, commits and description as files in a context dir passed via `--add-dir` instead of running git.
- `--settings '{"disableSkillShellExecution":true}'`. A skill's inline shell commands (an exclamation mark right before a backtick-quoted command) become a placeholder. Never write that syntax out in a skill, this one included: loading it would try to run it. Without Bash the CLI (2.1.341) refuses those commands anyway, but then the whole skill fails to load.
- The prompt via stdin, and `env_remove("CLAUDECODE")`.

`args_lock_down_the_session` and the e2e test `full_review_and_post_flow` assert these flags. Extend them if you add flags. Never add `--dangerously-skip-permissions` or Bash.

## Ticket context (`tickets/`)

- Jira tokens follow the token rules above. They are stored under the keychain account `ticket-source:<id>` (`Service::ticket_secret_id`), written only by `Service::save_ticket_source` (verified with `/rest/api/2/myself` first), and removed by `delete_ticket_source` or when a source switches to MCP. Guard test: `ticket_source_tokens_live_in_the_secret_store_never_in_the_database`.
- Ticket keys come from author-controlled text. Only keys from the configured `ticketProjectKeys` are fetched, and every key must match `KEY_RE` before it goes into a URL or prompt.
- Ticket text is untrusted. It is fenced in `tickets.md`, the prompt says it is data, and `steering_attempt` checks it before auto-approval.
- The MCP fetcher (`ToolPolicy::TicketFetcher`) must keep `--tools ""`, `--permission-mode dontAsk` and an `--allowed-tools` list of validated `mcp__<server>__<tool>` names (no wildcards). It runs in an empty dir and never sees PR content. The user's other MCP servers are loaded and visible to it, and `dontAsk` is what denies them. `fetcher_args_allow_only_the_named_mcp_tools` and `fetch_runs_a_locked_down_session` assert this.
- The reviewer never gets MCP or network access for tickets.

## Skills

Custom skills are copied into a per-review plugin dir (`review/skills.rs`). Symlinks inside skill folders are skipped on purpose.

Skills installed from skills.sh (`skill_registry/`) are untrusted third-party input:
- Frontmatter `hooks` run commands even under the reviewer flags. `write_installed` writes its own frontmatter with only `name` and `description`. `real_claude_installed_skills_cannot_run_commands` checks this against the real CLI.
- `snapshot.rs` rejects paths that leave the skill folder and hidden Unicode, and drops dot entries and any second `skill.md` (macOS would overwrite the real one). Keep `is_safe_path` on the write path too.
- The user previews every file before install and update, and the digest makes sure that version is stored. Never update a skill automatically.

## Thread check

`review/thread_check.rs` is a reviewer run (same flags, context dir via `--add-dir`, no plugin) whose answer preselects threads to resolve on the forge from the user's account. Thread replies are untrusted. Keep in code:
- Scope: only threads whose first comment `is_me`, open and resolvable. `resolve` re-checks this against a fresh `list_comments`, never trusting ids from the UI, and refuses everything when the head moved.
- A fingerprint over comment ids and bodies; a thread changed since the check is skipped.
- `resolution_steering` in someone else's reply, `hides_text`, or steering in added diff lines means nothing is preselected.
- Forge ids never reach the model (labels `T1..Tn`), comment bodies are fenced, model reasons are plain text in the UI and never posted.
`check_runs_locked_down`, `thread_check_judges_only_my_threads_and_resolves_nothing` and `resolving_rechecks_every_thread_with_the_forge` guard this.

The skill writing chat (`review/skill_chat.rs`) is a reviewer run (same flags, no `--add-dir`, no plugin) on a default-branch checkout, or in an empty dir. What it proposes can end up instructing the reviewer, so `checked_proposal` strips every frontmatter block (inline skills would keep `hooks`), rejects hidden Unicode and warns about steering wording. The user applies and saves proposals by hand. `chat_runs_locked_down` and `proposals_never_carry_frontmatter` guard this.
