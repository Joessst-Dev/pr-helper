/**
 * Splits a SKILL.md into its frontmatter block (with the `---` lines) and the body, like
 * `split_frontmatter` in the backend.
 */
export function splitFrontmatter(text: string): { front: string; body: string } {
  const trimmed = text.replace(/^﻿+/, "").trimStart();
  const match = /^---[^\S\n]*\n(?:[^\n]*\n)*?---[^\S\n]*(?:\n|$)/.exec(trimmed);
  if (!match) return { front: "", body: trimmed };
  return { front: match[0].trimEnd(), body: trimmed.slice(match[0].length).replace(/^\s*\n/, "") };
}
