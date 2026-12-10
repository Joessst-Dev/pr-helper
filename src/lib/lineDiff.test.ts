import { describe, expect, it } from "vitest";
import { lineDiff } from "./lineDiff";
import { splitFrontmatter } from "./skillText";

const marks = (before: string, after: string) =>
  lineDiff(before, after).map((l) => `${{ same: " ", add: "+", del: "-" }[l.kind]}${l.text}`);

describe("lineDiff", () => {
  it("marks changed lines and keeps the rest", () => {
    expect(marks("a\nb\nc", "a\nB\nc\nd")).toEqual([" a", "-b", "+B", " c", "+d"]);
    expect(marks("", "a")).toEqual(["+a"]);
    expect(marks("a", "")).toEqual(["-a"]);
  });
});

describe("splitFrontmatter", () => {
  it("separates a frontmatter block from the body", () => {
    expect(splitFrontmatter("---\nname: a\n---\n\nBody\n")).toEqual({ front: "---\nname: a\n---", body: "Body\n" });
    expect(splitFrontmatter("---\r\nname: a\r\n---\r\nBody")).toEqual({
      front: "---\r\nname: a\r\n---",
      body: "Body",
    });
  });

  it("treats an unclosed block as body", () => {
    expect(splitFrontmatter("---\nBody")).toEqual({ front: "", body: "---\nBody" });
    expect(splitFrontmatter("Body\n---\nmore")).toEqual({ front: "", body: "Body\n---\nmore" });
  });
});
