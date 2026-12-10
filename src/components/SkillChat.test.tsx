import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { SkillsEditor } from "../pages/ServerPages";
import type { SkillChatReply } from "../lib/bindings/SkillChatReply";
import type { Skill } from "../lib/bindings/Skill";

const api = vi.hoisted(() => ({
  listSkills: vi.fn(),
  saveSkill: vi.fn(),
  skillChatTurn: vi.fn(),
  cancelSkillChat: vi.fn(),
}));
const events = vi.hoisted(() => ({ listeners: new Map<string, (e: { payload: unknown }) => void>() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, handler: (e: { payload: unknown }) => void) => {
    events.listeners.set(name, handler);
    return Promise.resolve(() => {});
  },
}));
vi.mock("../lib/api", () => ({ api, errorMessage: (e: unknown) => String(e) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));

const COMMIT = "a".repeat(40);

const reply = (over: Partial<SkillChatReply> = {}): SkillChatReply => ({
  reply: "I looked at src/error.rs.",
  proposal: {
    name: "Errors",
    description: "When errors are handled",
    content: "Never unwrap.",
    warnings: [],
  },
  proposalError: null,
  notes: "errors live in src/error.rs",
  commit: COMMIT,
  repoPath: "Team/App",
  codeError: null,
  costUsd: 0.02,
  ...over,
});

const saved: Skill = {
  id: "skill-1",
  serverId: "srv",
  repo: "team/app",
  name: "Mine",
  description: "old",
  path: null,
  content: "---\nname: mine\n---\n\nOld rule.\n",
  registry: null,
  enabled: true,
  createdAt: "",
};

async function openChat(button: "Add skill" | "Edit") {
  const user = userEvent.setup();
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <SkillsEditor serverId="srv" />
    </QueryClientProvider>,
  );
  await user.click(await screen.findByRole("button", { name: button }));
  await user.click(screen.getByRole("button", { name: "Write with AI" }));
  return user;
}

type User = ReturnType<typeof userEvent.setup>;

async function say(user: User, text: string) {
  await user.type(screen.getByLabelText("Message to the AI"), text);
  await user.click(screen.getByRole("button", { name: "Send" }));
}

const editor = () => screen.getByLabelText(/^SKILL\.md/);

describe("writing a skill with AI", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    api.listSkills.mockResolvedValue([saved]);
    api.skillChatTurn.mockResolvedValue(reply());
    api.cancelSkillChat.mockResolvedValue(true);
    api.saveSkill.mockResolvedValue(saved);
  });

  it("changes the draft only when the proposal is taken and keeps own frontmatter", async () => {
    const user = await openChat("Edit");
    await say(user, "Stricter please");

    const proposal = await screen.findByRole("region", { name: "Proposed skill" });
    expect(within(proposal).getByText("Never unwrap.", { exact: false })).toBeInTheDocument();
    expect(screen.getByText("I looked at src/error.rs.")).toBeInTheDocument();
    expect(screen.getByText("Reading team/app at aaaaaaa.")).toBeInTheDocument();
    expect(editor()).toHaveValue(saved.content);

    await user.click(within(proposal).getByRole("button", { name: "Use this draft" }));
    expect(editor()).toHaveValue("---\nname: mine\n---\n\nNever unwrap.\n");
    expect(screen.getByLabelText(/^When to use/)).toHaveValue("When errors are handled");
    // The name the user gave stays, and saving is still up to them.
    expect(screen.getByLabelText("Name")).toHaveValue("Mine");
    expect(api.saveSkill).not.toHaveBeenCalled();
  });

  it("sends the edited draft, the open proposal and what it learned with the next message", async () => {
    const user = await openChat("Edit");
    await say(user, "Stricter please");
    await screen.findByRole("region", { name: "Proposed skill" });

    await user.type(editor(), "Mine too.");
    expect(screen.getByText(/You edited the draft/)).toBeInTheDocument();
    api.skillChatTurn.mockResolvedValue(reply({ reply: "Which errors?", proposal: null }));
    await say(user, "More");
    expect(await screen.findByText("Which errors?")).toBeInTheDocument();
    // A question keeps the earlier proposal.
    expect(screen.getByRole("region", { name: "Proposed skill" })).toBeInTheDocument();

    const [input] = api.skillChatTurn.mock.calls[1];
    expect(input).toMatchObject({
      serverId: "srv",
      repo: "team/app",
      content: `${saved.content}Mine too.`,
      pending: { content: "Never unwrap.", description: "When errors are handled" },
      baseSha: COMMIT,
      baseRepo: "Team/App",
      notes: "errors live in src/error.rs",
    });
    expect(input.messages.map((m: { role: string }) => m.role)).toEqual(["user", "assistant", "user"]);

    // Another repository knows nothing about this one.
    await user.type(screen.getByLabelText(/^Repository/), "2");
    await say(user, "Again");
    expect(api.skillChatTurn.mock.calls[2][0]).toMatchObject({ repo: "team/app2", baseSha: null, baseRepo: null, notes: "" });
  });

  it("stops a running turn and ignores its late answer", async () => {
    let answer: (r: SkillChatReply) => void = () => {};
    api.skillChatTurn.mockReturnValue(new Promise<SkillChatReply>((resolve) => (answer = resolve)));
    const user = await openChat("Add skill");
    await say(user, "Check tests");
    await user.click(screen.getByRole("button", { name: "Stop" }));

    const [, requestId] = api.skillChatTurn.mock.calls[0];
    expect(api.cancelSkillChat).toHaveBeenCalledWith(requestId);
    expect(screen.getByLabelText("Message to the AI")).toHaveValue("Check tests");
    answer(reply());
    await Promise.resolve();
    expect(screen.queryByRole("region", { name: "Proposed skill" })).toBeNull();
  });

  it("says that it is fetching the repository, for its own turn only", async () => {
    api.skillChatTurn.mockReturnValue(new Promise(() => {}));
    const user = await openChat("Edit");
    await say(user, "Go");
    const [, requestId] = api.skillChatTurn.mock.calls[0];
    const emit = (id: string, fetching: boolean) =>
      act(() => events.listeners.get("skill-chat-fetching")!({ payload: { requestId: id, fetching } }));

    emit("someone-else", true);
    expect(screen.getByRole("status")).toHaveTextContent("Thinking…");
    emit(requestId, true);
    expect(screen.getByRole("status")).toHaveTextContent("Fetching the repository…");
    emit(requestId, false);
    expect(screen.getByRole("status")).toHaveTextContent("Thinking…");
  });

  it("says when the repository could not be read and why a proposal was dropped", async () => {
    api.skillChatTurn.mockResolvedValue(
      reply({
        commit: null,
        repoPath: null,
        codeError: "git fetch failed",
        proposal: null,
        proposalError: "The proposal contained hidden characters and was dropped.",
      }),
    );
    const user = await openChat("Edit");
    await say(user, "Go");
    expect(await screen.findByText(/Could not read team\/app.*git fetch failed/)).toBeInTheDocument();
    expect(screen.getByText(/hidden characters/)).toBeInTheDocument();
  });

  it("puts the message back when the turn fails", async () => {
    api.skillChatTurn.mockRejectedValue("claude not found");
    const user = await openChat("Add skill");
    await say(user, "Check tests");
    expect(await screen.findByText(/claude not found/)).toBeInTheDocument();
    expect(screen.getByLabelText("Message to the AI")).toHaveValue("Check tests");
  });
});
