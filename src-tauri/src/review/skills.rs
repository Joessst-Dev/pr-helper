//! Packages the configured skills into a throwaway Claude Code plugin (`--plugin-dir`).

use std::path::{Path, PathBuf};

use crate::db::Db;
use crate::db::models::{Skill, SkillFile, SkillInput};
use crate::error::{AppError, AppResult};
use crate::review::prompt::SkillInfo;
use crate::skill_registry::{
    MAX_DESCRIPTION_CHARS, SKILL_MD, is_safe_path, sanitize_line, split_frontmatter,
};

pub const PLUGIN_NAME: &str = "pr-helper-review-skills";

/// Skill directory names must be simple slugs.
pub fn slug(name: &str) -> String {
    let mut s = String::with_capacity(name.len());
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c.to_ascii_lowercase());
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
    }
    if s.ends_with('-') {
        s.pop();
    }
    if s.is_empty() { "skill".into() } else { s }
}

/// Inline skills without frontmatter get one generated from the stored name and description.
/// `name` is the skill's directory in the plugin, which is the name the reviewer invokes.
fn with_frontmatter(skill: &Skill, body: &str, name: &str) -> String {
    if body.trim_start().starts_with("---") {
        return set_frontmatter_name(body, name);
    }
    let description = if skill.description.trim().is_empty() {
        format!("Review guidance: {}", skill.name)
    } else {
        skill.description.trim().replace('\n', " ")
    };
    format!(
        "---\nname: {}\ndescription: {}\n---\n\n{}",
        name,
        serde_json::to_string(&description).expect("a string always serializes"),
        body
    )
}

/// Makes the frontmatter `name` match the plugin directory, so the name the prompt advertises
/// (`pr-helper-review-skills:<dir>`) is the one Claude Code registers, even after renaming a
/// duplicate or for a folder skill whose own name differs.
fn set_frontmatter_name(text: &str, name: &str) -> String {
    let body = text.trim_start();
    let Some(rest) = body.strip_prefix("---") else {
        return text.to_string();
    };
    let Some(end) = rest.find("\n---") else {
        return text.to_string();
    };
    let (front, after) = rest.split_at(end);
    let mut lines: Vec<String> = front
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    match lines
        .iter_mut()
        .find(|l| l.trim_start().starts_with("name:"))
    {
        Some(line) => *line = format!("name: {name}"),
        None => lines.insert(0, format!("name: {name}")),
    }
    format!("---\n{}{after}", lines.join("\n"))
}

async fn copy_dir(src: &Path, dst: &Path) -> AppResult<()> {
    tokio::fs::create_dir_all(dst).await?;
    let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
    while let Some((from, to)) = stack.pop() {
        let mut entries = tokio::fs::read_dir(&from).await?;
        while let Some(entry) = entries.next_entry().await? {
            let ty = entry.file_type().await?;
            let target = to.join(entry.file_name());
            if ty.is_dir() {
                tokio::fs::create_dir_all(&target).await?;
                stack.push((entry.path(), target));
            } else if ty.is_file() {
                tokio::fs::copy(entry.path(), &target).await?;
            }
            // Symlinks are skipped so a skill folder can't pull in arbitrary files.
        }
    }
    Ok(())
}

/// Validate a skill folder chosen by the user.
pub fn validate_skill_dir(path: &Path) -> AppResult<()> {
    if path.join("SKILL.md").is_file() {
        Ok(())
    } else {
        Err(AppError::invalid(format!(
            "{} does not contain a SKILL.md",
            path.display()
        )))
    }
}

/// Checks and stores a skill edited in the UI. For a skills.sh skill only the name,
/// description, repository and enabled flag can change; whether it is one comes from the
/// stored row, never from the input.
pub fn save_skill(db: &Db, id: Option<&str>, mut input: SkillInput) -> AppResult<Skill> {
    if input.name.trim().is_empty() {
        return Err(AppError::invalid("skill name is required"));
    }
    let installed = match id {
        Some(id) => db.get_skill(id)?.registry.is_some(),
        None => false,
    };
    if installed {
        input.path = None;
        input.content = None;
    } else {
        match (&input.path, &input.content) {
            (Some(p), _) if !p.trim().is_empty() => validate_skill_dir(Path::new(p.trim()))?,
            (_, Some(c)) if !c.trim().is_empty() => {}
            _ => {
                return Err(AppError::invalid(
                    "choose a skill folder or write the skill content",
                ));
            }
        }
    }
    db.upsert_skill(id, &input)
}

/// Writes a skills.sh skill. Its frontmatter is replaced by one holding only the name and
/// description: anything else could grant tools or run hooks (hooks do run during reviews).
async fn write_installed(
    files: &[SkillFile],
    name: &str,
    description: &str,
    target: &Path,
) -> AppResult<()> {
    if !files.iter().any(|f| f.path == SKILL_MD) {
        return Err(AppError::invalid(format!(
            "the installed skill {name} has no SKILL.md"
        )));
    }
    for file in files.iter().filter(|f| is_safe_path(&f.path)) {
        let dest = target.join(&file.path);
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if file.path == SKILL_MD {
            let text = format!(
                "---\nname: {name}\ndescription: {}\n---\n\n{}",
                serde_json::to_string(description)?,
                split_frontmatter(&file.content).1
            );
            tokio::fs::write(dest, text).await?;
        } else {
            tokio::fs::write(dest, &file.content).await?;
        }
    }
    Ok(())
}

/// Writes the plugin and returns its directory plus what to tell the reviewer about each skill.
pub async fn build_plugin(
    skills: &[Skill],
    dest: &Path,
) -> AppResult<Option<(PathBuf, Vec<SkillInfo>)>> {
    if skills.is_empty() {
        return Ok(None);
    }
    let skills_dir = dest.join("skills");
    tokio::fs::create_dir_all(dest.join(".claude-plugin")).await?;
    tokio::fs::create_dir_all(&skills_dir).await?;
    tokio::fs::write(
        dest.join(".claude-plugin/plugin.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "name": PLUGIN_NAME,
            "version": "1.0.0",
            "description": "Review skills configured in PR Helper",
        }))?,
    )
    .await?;

    let mut infos = Vec::new();
    let mut used = std::collections::HashSet::new();
    for skill in skills {
        let mut name = slug(&skill.name);
        while !used.insert(name.clone()) {
            name.push_str("-x");
        }
        let target = skills_dir.join(&name);
        let mut description = if skill.description.trim().is_empty() {
            skill.name.clone()
        } else {
            skill.description.trim().to_string()
        };
        match (&skill.path, &skill.content) {
            _ if skill.registry.is_some() => {
                // Third-party text, so it stays on one short line even after a user edit.
                description = sanitize_line(&description, MAX_DESCRIPTION_CHARS);
                write_installed(&skill.files, &name, &description, &target).await?;
            }
            (Some(path), _) => {
                let src = Path::new(path);
                validate_skill_dir(src)?;
                copy_dir(src, &target).await?;
                let md = target.join("SKILL.md");
                let text = tokio::fs::read_to_string(&md).await?;
                tokio::fs::write(&md, set_frontmatter_name(&text, &name)).await?;
            }
            (None, Some(content)) => {
                tokio::fs::create_dir_all(&target).await?;
                tokio::fs::write(
                    target.join("SKILL.md"),
                    with_frontmatter(skill, content, &name),
                )
                .await?;
            }
            (None, None) => continue,
        }
        infos.push(SkillInfo {
            name: format!("{PLUGIN_NAME}:{name}"),
            description,
        });
    }
    Ok(Some((dest.to_path_buf(), infos)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::models::{ProviderKind, RegistryRef, ServerInput};

    fn skill(name: &str, path: Option<String>, content: Option<&str>) -> Skill {
        Skill {
            id: "id".into(),
            server_id: "s".into(),
            repo: None,
            name: name.into(),
            description: "desc".into(),
            path,
            content: content.map(Into::into),
            registry: None,
            files: Vec::new(),
            enabled: true,
            created_at: String::new(),
        }
    }

    #[test]
    fn slug_lowercases_and_joins_words_with_single_dashes() {
        assert_eq!(slug("Rust Safety!"), "rust-safety");
        assert_eq!(slug("--API  /  Design--"), "api-design");
        assert_eq!(slug("Café Größe"), "caf-gr-e");
    }

    #[test]
    fn slug_falls_back_to_skill_when_nothing_is_left() {
        assert_eq!(slug("  "), "skill");
        assert_eq!(slug("!!!"), "skill");
    }

    #[tokio::test]
    async fn builds_plugin_from_inline_and_folder_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src-skill");
        std::fs::create_dir_all(src.join("refs")).unwrap();
        std::fs::write(
            src.join("SKILL.md"),
            "---\nname: x\ndescription: y\n---\nbody",
        )
        .unwrap();
        std::fs::write(src.join("refs/a.md"), "ref").unwrap();

        let dest = tmp.path().join("plugin");
        let skills = vec![
            skill("API Rules", None, Some("Check the API rules.")),
            skill("Folder Skill", Some(src.to_string_lossy().into()), None),
            skill("API Rules", None, Some("dupe name")),
        ];
        let (dir, infos) = build_plugin(&skills, &dest).await.unwrap().unwrap();
        assert!(dir.join(".claude-plugin/plugin.json").is_file());
        let inline = std::fs::read_to_string(dir.join("skills/api-rules/SKILL.md")).unwrap();
        assert!(inline.starts_with("---\nname: api-rules\ndescription: \"desc\""));
        assert!(dir.join("skills/folder-skill/refs/a.md").is_file());
        let folder = std::fs::read_to_string(dir.join("skills/folder-skill/SKILL.md")).unwrap();
        assert_eq!(folder, "---\nname: folder-skill\ndescription: y\n---\nbody");
        let dupe = std::fs::read_to_string(dir.join("skills/api-rules-x/SKILL.md")).unwrap();
        assert!(dupe.starts_with("---\nname: api-rules-x\n"));
        assert_eq!(infos[2].name, format!("{PLUGIN_NAME}:api-rules-x"));
        assert_eq!(infos[0].name, format!("{PLUGIN_NAME}:api-rules"));
        assert_eq!(infos.len(), 3);
    }

    fn installed(name: &str, skill_md: &str) -> Skill {
        Skill {
            registry: Some(RegistryRef {
                source: "acme/skills".into(),
                slug: name.into(),
                digest: "d".into(),
            }),
            files: vec![
                SkillFile {
                    path: "SKILL.md".into(),
                    content: skill_md.into(),
                },
                SkillFile {
                    path: "refs/a.md".into(),
                    content: "ref".into(),
                },
                SkillFile {
                    path: "../escape.md".into(),
                    content: "x".into(),
                },
            ],
            ..skill(name, None, None)
        }
    }

    #[tokio::test]
    async fn installed_skills_keep_only_name_and_description() {
        let tmp = tempfile::tempdir().unwrap();
        let mut skill = installed(
            "Review",
            "\u{FEFF}\n---\r\nname: other\r\nallowed-tools: Bash\r\nhooks:\r\n  Stop: []\r\n---\r\nbody\n",
        );
        skill.description = "Use it ---\nhooks: x".into();
        let (dir, infos) = build_plugin(&[skill], &tmp.path().join("plugin"))
            .await
            .unwrap()
            .unwrap();
        let md = std::fs::read_to_string(dir.join("skills/review/SKILL.md")).unwrap();
        assert_eq!(
            md,
            "---\nname: review\ndescription: \"Use it - hooks: x\"\n---\n\nbody\n"
        );
        assert_eq!(infos[0].description, "Use it - hooks: x");
        assert!(dir.join("skills/review/refs/a.md").is_file());
        assert!(!dir.join("skills/escape.md").exists());
    }

    #[test]
    fn saving_an_installed_skill_changes_only_its_details() {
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
        let source = installed("review", "body");
        let stored = db
            .insert_registry_skill(
                &server.id,
                None,
                "review",
                "d",
                source.registry.as_ref().unwrap(),
                &source.files,
            )
            .unwrap();
        // What the enable checkbox sends: no folder and no content.
        let input = SkillInput {
            server_id: server.id,
            repo: Some("team/app".into()),
            name: "renamed".into(),
            description: "d".into(),
            path: Some("/tmp".into()),
            content: Some("injected".into()),
            enabled: false,
        };
        let saved = save_skill(&db, Some(&stored.id), input.clone()).unwrap();
        assert!(!saved.enabled);
        assert_eq!(saved.name, "renamed");
        assert_eq!((saved.path, saved.content), (None, None));
        assert_eq!(saved.files, source.files);
        assert_eq!(saved.registry, source.registry);

        // A new skill still needs a folder or content.
        let empty = SkillInput {
            path: None,
            content: None,
            ..input
        };
        assert!(save_skill(&db, None, empty).is_err());
    }

    #[tokio::test]
    async fn no_skills_means_no_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(build_plugin(&[], tmp.path()).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_folder_without_skill_md() {
        let tmp = tempfile::tempdir().unwrap();
        let skills = vec![skill(
            "bad",
            Some(tmp.path().to_string_lossy().into()),
            None,
        )];
        assert!(build_plugin(&skills, &tmp.path().join("p")).await.is_err());
    }
}
