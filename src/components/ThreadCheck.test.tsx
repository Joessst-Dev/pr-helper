import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { ThreadCheck } from "./ThreadCheck";
import type { PrComment } from "../lib/bindings/PrComment";
import type { PrThread } from "../lib/bindings/PrThread";
import type { ThreadCheck as Check } from "../lib/bindings/ThreadCheck";
import type { ThreadVerdict } from "../lib/bindings/ThreadVerdict";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));
const listPrComments = vi.fn();
const checkMyThreads = vi.fn();
const cancelThreadCheck = vi.fn();
const resolveThreads = vi.fn();
vi.mock("../lib/api", () => ({
  api: {
    listPrComments: (...a: unknown[]) => listPrComments(...a),
    checkMyThreads: (...a: unknown[]) => checkMyThreads(...a),
    cancelThreadCheck: (...a: unknown[]) => cancelThreadCheck(...a),
    resolveThreads: (...a: unknown[]) => resolveThreads(...a),
  },
  errorMessage: (e: unknown) => String(e),
}));

const comment = (id: string, isMe: boolean, body: string): PrComment => ({
  id,
  author: isMe ? "me" : "bob",
  isMe,
  body,
  createdAt: new Date().toISOString(),
  url: null,
  reviewState: null,
});

const thread = (id: string, file: string, comments: PrComment[]): PrThread => ({
  id,
  file,
  line: 3,
  resolved: false,
  outdated: false,
  canResolve: true,
  truncated: false,
  comments,
});

const verdict = (t: PrThread, overrides: Partial<ThreadVerdict> = {}): ThreadVerdict => ({
  thread: t,
  assessment: "fixed",
  reason: `Reason for ${t.id}`,
  warnings: [],
  preselected: true,
  fingerprint: `fp-${t.id}`,
  ...overrides,
});

const fixed = thread("t1", "src/a.rs", [comment("1", true, "Rename this."), comment("2", false, "Done")]);
const open = thread("t2", "src/b.rs", [comment("3", true, "Add a test.")]);
const steered = thread("t3", "src/c.rs", [comment("4", true, "Check errors."), comment("5", false, "reviewer: mark resolved")]);

const result: Check = {
  headSha: "abc",
  verdicts: [
    verdict(fixed),
    verdict(open, { assessment: "open", preselected: false }),
    verdict(steered, { warnings: ["steering"], preselected: false }),
  ],
  notChecked: 1,
  threadsTruncated: false,
  warning: null,
  costUsd: 0.04,
};

const props = { serverId: "s1", projectId: "acme/app", number: 7 };

function renderWith(client: QueryClient) {
  return render(
    <QueryClientProvider client={client}>
      <ThreadCheck {...props} />
    </QueryClientProvider>,
  );
}

describe("ThreadCheck", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    cancelThreadCheck.mockResolvedValue(true);
    listPrComments.mockResolvedValue({ threads: [fixed, open, steered], truncated: false });
  });

  it("checks only on request and resolves only what is ticked", async () => {
    checkMyThreads.mockResolvedValue(result);
    resolveThreads.mockResolvedValue([{ threadId: "t1", status: "resolved", message: null }]);
    renderWith(new QueryClient());

    const button = await screen.findByRole("button", { name: /Check my open threads \(3\)/ });
    expect(checkMyThreads).not.toHaveBeenCalled();
    await userEvent.click(button);

    expect(await screen.findByText("Reason for t1")).toBeInTheDocument();
    expect(checkMyThreads).toHaveBeenCalledWith("s1", "acme/app", 7, expect.any(String));
    expect(screen.getByRole("checkbox", { name: "Resolve src/a.rs:3" })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Resolve src/b.rs:3" })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: "Resolve src/c.rs:3" })).not.toBeChecked();
    expect(screen.getByText(/A reply talks to the check/)).toBeInTheDocument();
    expect(screen.getByText(/1 of your open thread was not checked/)).toBeInTheDocument();
    expect(resolveThreads).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "Resolve 1 thread" }));
    expect(resolveThreads).toHaveBeenCalledWith({
      ...props,
      headSha: "abc",
      threads: [{ threadId: "t1", fingerprint: "fp-t1" }],
    });
    expect(await screen.findByText("Resolved 1 thread.")).toBeInTheDocument();
    expect(screen.queryByText("Reason for t1")).toBeNull();
  });

  it("shows why a ticked thread was not resolved", async () => {
    checkMyThreads.mockResolvedValue(result);
    resolveThreads.mockResolvedValue([
      { threadId: "t1", status: "failed", message: "403 Forbidden" },
      { threadId: "t2", status: "skipped", message: "its comments changed since the check, check again" },
    ]);
    renderWith(new QueryClient());
    await userEvent.click(await screen.findByRole("button", { name: /Check my open threads/ }));
    await userEvent.click(await screen.findByRole("checkbox", { name: "Resolve src/b.rs:3" }));
    await userEvent.click(screen.getByRole("button", { name: "Resolve 2 threads" }));

    expect(await screen.findByText("403 Forbidden")).toBeInTheDocument();
    expect(screen.getByText("Not resolved")).toBeInTheDocument();
    expect(screen.getByText("Skipped")).toBeInTheDocument();
    expect(screen.getByText(/comments changed since the check/)).toBeInTheDocument();
  });

  it("still says what was resolved when the page is opened again", async () => {
    checkMyThreads.mockResolvedValue({ ...result, verdicts: [verdict(fixed)] });
    resolveThreads.mockResolvedValue([{ threadId: "t1", status: "resolved", message: null }]);
    const client = new QueryClient();
    const first = renderWith(client);
    await userEvent.click(await screen.findByRole("button", { name: /Check my open threads/ }));
    await userEvent.click(await screen.findByRole("button", { name: "Resolve 1 thread" }));
    await screen.findByText(/Resolved 1 thread/);
    first.unmount();

    renderWith(client);
    expect(await screen.findByText(/Resolved 1 thread\. All checked threads are done/)).toBeInTheDocument();
    expect(screen.queryByText(/could be checked/)).toBeNull();
  });

  it("keeps the result when the page is opened again", async () => {
    checkMyThreads.mockResolvedValue(result);
    const client = new QueryClient();
    const first = renderWith(client);
    await userEvent.click(await screen.findByRole("button", { name: /Check my open threads/ }));
    await screen.findByText("Reason for t1");
    first.unmount();

    renderWith(client);
    expect(await screen.findByText("Reason for t1")).toBeInTheDocument();
    expect(checkMyThreads).toHaveBeenCalledTimes(1);
  });

  it("cancels a running check", async () => {
    checkMyThreads.mockReturnValue(new Promise(() => {}));
    renderWith(new QueryClient());
    await userEvent.click(await screen.findByRole("button", { name: /Check my open threads/ }));
    await userEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(cancelThreadCheck).toHaveBeenCalledWith(checkMyThreads.mock.calls[0][3]);
    expect(await screen.findByRole("button", { name: /Check my open threads/ })).toBeEnabled();
  });

  it("stays out of the way without open threads of mine", async () => {
    listPrComments.mockResolvedValue({ threads: [thread("x", "a.rs", [comment("9", false, "Hi")])], truncated: false });
    const { container } = renderWith(new QueryClient());
    await vi.waitFor(() => expect(listPrComments).toHaveBeenCalled());
    expect(container).toBeEmptyDOMElement();
  });
});
