import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { RegistryUpdate } from "./RegistrySkills";
import { SkillsEditor } from "../pages/ServerPages";
import type { RegistryPreview } from "../lib/bindings/RegistryPreview";
import type { Skill } from "../lib/bindings/Skill";

const api = vi.hoisted(() => ({
  listSkills: vi.fn(),
  saveSkill: vi.fn(),
  deleteSkill: vi.fn(),
  searchRegistrySkills: vi.fn(),
  previewRegistrySkill: vi.fn(),
  previewRegistryUpdate: vi.fn(),
  installRegistrySkill: vi.fn(),
  updateRegistrySkill: vi.fn(),
}));
vi.mock("../lib/api", () => ({ api, errorMessage: (e: unknown) => String(e) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));

const preview: RegistryPreview = {
  name: "review",
  description: "Use for reviews.",
  digest: "new",
  files: [
    { path: "SKILL.md", content: "<img src=x> read me", change: null },
    { path: "refs/a.md", content: "reference", change: null },
  ],
  skipped: [".claude/settings.json"],
  warnings: ["SKILL.md contains invisible characters."],
};

const installed: Skill = {
  id: "skill-1",
  serverId: "srv",
  repo: "team/app",
  name: "My review",
  description: "mine",
  path: null,
  content: null,
  registry: { source: "acme/skills", slug: "review", digest: "old" },
  enabled: true,
  createdAt: "",
};

function renderWithClient(ui: ReactNode) {
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      {ui}
    </QueryClientProvider>,
  );
}

describe("skills.sh skills", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    api.listSkills.mockResolvedValue([]);
    api.searchRegistrySkills.mockResolvedValue([
      { source: "acme/skills", slug: "review", name: "Code review", installs: 1234 },
    ]);
    api.previewRegistrySkill.mockResolvedValue(preview);
    api.installRegistrySkill.mockResolvedValue(installed);
    api.updateRegistrySkill.mockResolvedValue(installed);
    api.saveSkill.mockResolvedValue(installed);
  });

  it("searches, shows every file as text and installs the previewed version for a repository", async () => {
    const user = userEvent.setup();
    renderWithClient(<SkillsEditor serverId="srv" />);
    await user.click(screen.getByRole("button", { name: "Add skill" }));
    await user.selectOptions(screen.getByLabelText("Source"), "registry");
    await user.type(screen.getByLabelText(/^Repository/), "team/app");
    await user.type(screen.getByLabelText("Search skills.sh"), "review");
    await user.click(await screen.findByRole("button", { name: /Code review/ }));

    expect(await screen.findByLabelText("SKILL.md")).toHaveTextContent("<img src=x> read me");
    expect(screen.getByText("SKILL.md contains invisible characters.")).toBeInTheDocument();
    expect(screen.getByText("Not installed: .claude/settings.json")).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "refs/a.md" }));
    expect(screen.getByLabelText("refs/a.md")).toHaveTextContent("reference");
    expect(api.installRegistrySkill).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Install for team/app" }));
    await waitFor(() => expect(screen.queryByRole("button", { name: /Install for/ })).toBeNull());
    expect(api.installRegistrySkill).toHaveBeenCalledWith({
      serverId: "srv",
      repo: "team/app",
      source: "acme/skills",
      slug: "review",
      name: "review",
      description: "Use for reviews.",
      digest: "new",
    });
    // The typed search text is all that goes to skills.sh.
    expect(api.searchRegistrySkills.mock.calls.every(([q]) => "review".startsWith(q))).toBe(true);
  });

  it("hides the previous results once the search text is gone", async () => {
    const user = userEvent.setup();
    renderWithClient(<SkillsEditor serverId="srv" />);
    await user.click(screen.getByRole("button", { name: "Add skill" }));
    await user.selectOptions(screen.getByLabelText("Source"), "registry");
    const search = screen.getByLabelText("Search skills.sh");
    await user.type(search, "review");
    await screen.findByRole("button", { name: /^Code review/ });
    await user.clear(search);
    await waitFor(() => expect(screen.queryByRole("button", { name: /^Code review/ })).toBeNull());
  });

  it("leaves a newer draft alone when a cancelled install finishes", async () => {
    let finish: (skill: Skill) => void = () => {};
    api.installRegistrySkill.mockReturnValue(new Promise<Skill>((resolve) => (finish = resolve)));
    const user = userEvent.setup();
    renderWithClient(<SkillsEditor serverId="srv" />);
    await user.click(screen.getByRole("button", { name: "Add skill" }));
    await user.selectOptions(screen.getByLabelText("Source"), "registry");
    await user.type(screen.getByLabelText("Search skills.sh"), "review");
    await user.click(await screen.findByRole("button", { name: /^Code review/ }));
    await user.click(await screen.findByRole("button", { name: "Install for all repositories" }));
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await user.click(screen.getByRole("button", { name: "Add skill" }));
    await user.type(screen.getByLabelText("Name"), "half written");

    finish(installed);
    // The list is still refreshed, and the new draft survives.
    await waitFor(() => expect(api.listSkills).toHaveBeenCalledTimes(2));
    expect(screen.getByLabelText("Name")).toHaveValue("half written");
  });

  it("edits only the details of an installed skill", async () => {
    api.listSkills.mockResolvedValue([installed]);
    const user = userEvent.setup();
    renderWithClient(<SkillsEditor serverId="srv" />);
    await user.click(await screen.findByRole("button", { name: "Edit" }));
    expect(screen.queryByLabelText("Source")).toBeNull();
    expect(screen.queryByLabelText(/^SKILL\.md/)).toBeNull();
    await user.click(screen.getByRole("button", { name: "Save skill" }));
    await waitFor(() =>
      expect(api.saveSkill).toHaveBeenCalledWith(
        "skill-1",
        expect.objectContaining({ name: "My review", path: null, content: null }),
      ),
    );
  });

  it("shows what changed before replacing the installed version", async () => {
    api.previewRegistryUpdate.mockResolvedValue({
      ...preview,
      files: [
        { path: "SKILL.md", content: "new text", change: "changed" },
        { path: "old.md", content: "gone", change: "removed" },
      ],
    });
    const onClose = vi.fn();
    renderWithClient(<RegistryUpdate skill={installed} onClose={onClose} />);
    expect(await screen.findByLabelText("SKILL.md")).toHaveTextContent("new text");
    expect(screen.getByRole("button", { name: /old\.md/ })).toHaveTextContent("removed");
    expect(api.previewRegistryUpdate).toHaveBeenCalledWith("skill-1");
    expect(api.updateRegistrySkill).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Replace installed version" }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(api.updateRegistrySkill).toHaveBeenCalledWith("skill-1", "new");
  });

  it("offers nothing to replace when the skill is up to date", async () => {
    api.previewRegistryUpdate.mockResolvedValue({ ...preview, digest: "old" });
    renderWithClient(<RegistryUpdate skill={installed} onClose={vi.fn()} />);
    expect(await screen.findByText("Up to date.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Replace installed version" })).toBeNull();
  });
});
