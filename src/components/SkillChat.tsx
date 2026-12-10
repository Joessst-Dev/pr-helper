import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import clsx from "clsx";
import { Sparkles, TriangleAlert } from "lucide-react";
import { api, errorMessage } from "../lib/api";
import type { SkillChatMessage } from "../lib/bindings/SkillChatMessage";
import type { SkillChatFetching } from "../lib/bindings/SkillChatFetching";
import type { SkillProposal } from "../lib/bindings/SkillProposal";
import { useSkillChatFetching } from "../lib/events";
import { formatCost } from "../lib/format";
import { lineDiff } from "../lib/lineDiff";
import { splitFrontmatter } from "../lib/skillText";
import { Button, ErrorBanner, Spinner, TextArea } from "./ui";

/** The skill being edited. */
export type ChatDraft = { repo: string; name: string; description: string; content: string };

type Pending = {
  proposal: SkillProposal;
  /** The draft the question was asked about, to tell when it was edited since. */
  asked: Pick<ChatDraft, "content" | "description">;
};

/** What earlier turns learned about a repository; useless for any other one. */
type Grounding = {
  /** As typed in the editor. */
  repo: string | null;
  /** As the forge spells it; goes back with `commit`. */
  repoPath: string | null;
  commit: string | null;
  notes: string;
  codeError: string | null;
};

type Chat = {
  messages: SkillChatMessage[];
  pending: Pending | null;
  grounding: Grounding;
  busy: boolean;
  error: string | null;
  proposalError: string | null;
  cost: number;
};

const NEW_CHAT: Chat = {
  messages: [],
  pending: null,
  grounding: { repo: null, repoPath: null, commit: null, notes: "", codeError: null },
  busy: false,
  error: null,
  proposalError: null,
  cost: 0,
};

/** Runs the chat turns; cancels a running one when the owner goes away. */
function useSkillChat(serverId: string) {
  const running = useRef<{ id: string; text: string; before: SkillChatMessage[] } | null>(null);
  const [chat, setChat] = useState<Chat>(NEW_CHAT);
  const [input, setInput] = useState("");
  const [fetching, setFetching] = useState(false);
  useSkillChatFetching(
    useCallback((e: SkillChatFetching) => {
      if (e.requestId === running.current?.id) setFetching(e.fetching);
    }, []),
  );

  const cancel = () => {
    if (running.current) void api.cancelSkillChat(running.current.id).catch(() => {});
    running.current = null;
  };
  useEffect(() => cancel, []);

  /** Takes an unanswered message out of the conversation and back into the input. */
  const unsend = (turn: { text: string; before: SkillChatMessage[] }, error: string | null) => {
    setChat((c) => ({ ...c, messages: turn.before, busy: false, error }));
    setInput((typed) => typed || turn.text);
  };

  const send = async (draft: ChatDraft) => {
    const text = input.trim();
    if (!text || running.current) return;
    const turn = { id: crypto.randomUUID(), text, before: chat.messages };
    running.current = turn;
    setFetching(false);
    const messages: SkillChatMessage[] = [...chat.messages, { role: "user", text }];
    setChat((c) => ({ ...c, messages, busy: true, error: null, proposalError: null }));
    setInput("");

    const repo = draft.repo.trim() || null;
    const known = chat.grounding.repo === repo ? chat.grounding : null;
    const pending = chat.pending?.proposal;
    try {
      const reply = await api.skillChatTurn(
        {
          serverId,
          repo,
          name: draft.name,
          description: draft.description,
          content: draft.content,
          pending: pending ? { description: pending.description, content: pending.content } : null,
          messages,
          baseSha: known?.commit ?? null,
          baseRepo: known?.repoPath ?? null,
          notes: known?.notes ?? "",
        },
        turn.id,
      );
      if (running.current !== turn) return;
      running.current = null;
      const answer = reply.reply || (reply.proposal ? "Here is a proposal." : "(no answer)");
      setChat((c) => ({
        messages: [...messages, { role: "assistant", text: answer }],
        // A question keeps the earlier proposal on the table.
        pending: reply.proposal ? { proposal: reply.proposal, asked: draft } : c.pending,
        grounding: {
          repo,
          repoPath: reply.repoPath,
          commit: reply.commit,
          notes: reply.notes,
          codeError: reply.codeError,
        },
        busy: false,
        error: null,
        proposalError: reply.proposalError,
        cost: c.cost + (reply.costUsd ?? 0),
      }));
    } catch (e) {
      if (running.current !== turn) return;
      running.current = null;
      unsend(turn, errorMessage(e));
    }
  };

  const stop = () => {
    const turn = running.current;
    cancel();
    if (turn) unsend(turn, null);
  };
  const reset = () => {
    cancel();
    setChat(NEW_CHAT);
    setInput("");
  };
  const dropProposal = () => setChat((c) => ({ ...c, pending: null }));
  return { ...chat, fetching, input, setInput, send, stop, reset, dropProposal };
}

function Elapsed() {
  const [seconds, setSeconds] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => setSeconds((s) => s + 1), 1000);
    return () => clearInterval(timer);
  }, []);
  return <span>{seconds}s</span>;
}

function Warning({ children }: { children: string }) {
  return (
    <div className="flex items-start gap-2 text-xs text-warn">
      <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
      <span className="break-words">{children}</span>
    </div>
  );
}

function ContextLine({ repo, grounding }: { repo: string | null; grounding: Grounding }) {
  if (!repo) {
    return (
      <p className="text-xs text-muted">The AI only sees your text. Set a repository to let it read the code.</p>
    );
  }
  const known = grounding.repo === repo ? grounding : null;
  if (known?.codeError) {
    return <Warning>{`Could not read ${repo}, so the answer is based on your text only: ${known.codeError}`}</Warning>;
  }
  return (
    <p className="text-xs text-muted">
      {known?.commit
        ? `Reading ${repo} at ${known.commit.slice(0, 7)}.`
        : `The AI reads the default branch of ${repo}.`}
    </p>
  );
}

function ProposalCard({
  pending,
  draft,
  onUse,
  onDismiss,
}: {
  pending: Pending;
  draft: ChatDraft;
  onUse: () => void;
  onDismiss: () => void;
}) {
  const { proposal, asked } = pending;
  const body = splitFrontmatter(draft.content).body.trimEnd();
  // Typing in the chat renders this again, and the diff is quadratic in the number of lines.
  const diff = useMemo(() => lineDiff(body, proposal.content), [body, proposal.content]);
  const edited = draft.content !== asked.content || draft.description !== asked.description;
  return (
    <div className="space-y-2 rounded-md border border-line bg-panel p-3" role="region" aria-label="Proposed skill">
      <div className="text-xs font-medium text-muted">Proposed skill</div>
      {!draft.name.trim() && proposal.name && <div className="text-xs">Name: {proposal.name}</div>}
      {proposal.description && proposal.description !== draft.description && (
        <div className="text-xs">When to use: {proposal.description}</div>
      )}
      <pre className="max-h-80 overflow-auto rounded-md border border-line bg-bg py-1 text-[12px] whitespace-pre-wrap">
        {diff.map((line, i) => (
          <div
            key={i}
            data-kind={line.kind}
            className={clsx(
              "px-2",
              line.kind === "add" && "bg-ok-soft",
              line.kind === "del" && "bg-danger-soft text-muted line-through",
            )}
          >
            {line.kind === "add" ? "+ " : line.kind === "del" ? "- " : "  "}
            {line.text}
          </div>
        ))}
      </pre>
      {proposal.warnings.map((w) => (
        <Warning key={w}>{w}</Warning>
      ))}
      {edited && <Warning>You edited the draft since you asked. Using this replaces those edits.</Warning>}
      <div className="flex gap-2">
        <Button size="sm" onClick={onUse}>
          Use this draft
        </Button>
        <Button size="sm" variant="ghost" onClick={onDismiss}>
          Keep mine
        </Button>
      </div>
    </div>
  );
}

/**
 * A conversation with the AI about the skill in the editor. It never changes or saves the skill
 * by itself: a proposal is applied only when the user takes it.
 */
export function SkillChat({
  serverId,
  draft,
  onApply,
}: {
  serverId: string;
  draft: ChatDraft;
  onApply: (proposal: SkillProposal) => void;
}) {
  const [open, setOpen] = useState(false);
  const chat = useSkillChat(serverId);

  if (!open) {
    return (
      <Button variant="ghost" onClick={() => setOpen(true)}>
        <Sparkles className="size-3.5" /> Write with AI
      </Button>
    );
  }

  const send = () => void chat.send(draft);
  return (
    <div className="space-y-2 rounded-md border border-line bg-panel-2 p-3" role="region" aria-label="Write with AI">
      <div className="flex items-center gap-2 text-xs font-medium">
        <Sparkles className="size-3.5 text-muted" />
        Write with AI
        {chat.cost > 0 && <span className="font-normal text-muted">{formatCost(chat.cost)}</span>}
        <Button size="sm" variant="ghost" className="ml-auto" onClick={chat.reset} disabled={!chat.messages.length}>
          Start over
        </Button>
      </div>
      <ContextLine repo={draft.repo.trim() || null} grounding={chat.grounding} />
      {chat.messages.map((m, i) => (
        <div
          key={i}
          className={clsx(
            "rounded-md border border-line px-3 py-2 text-[13px] break-words whitespace-pre-wrap",
            m.role === "user" ? "ml-8 bg-accent-soft" : "mr-8 bg-bg",
          )}
        >
          <span className="sr-only">{m.role === "user" ? "You: " : "AI: "}</span>
          {m.text}
        </div>
      ))}
      {chat.proposalError && <Warning>{chat.proposalError}</Warning>}
      {chat.pending && (
        <ProposalCard
          pending={chat.pending}
          draft={draft}
          onUse={() => {
            onApply(chat.pending!.proposal);
            chat.dropProposal();
          }}
          onDismiss={chat.dropProposal}
        />
      )}
      {chat.error && <ErrorBanner error={`The AI could not answer: ${chat.error}`} />}
      <TextArea
        aria-label="Message to the AI"
        rows={3}
        placeholder={chat.messages.length ? "Reply or ask for a change" : "What should reviews check?"}
        value={chat.input}
        onChange={(e) => chat.setInput(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
            e.preventDefault();
            send();
          }
        }}
      />
      <div className="flex items-center gap-2">
        <Button size="sm" onClick={send} disabled={chat.busy || !chat.input.trim()}>
          Send
        </Button>
        {chat.busy && (
          <>
            <Button size="sm" variant="ghost" onClick={chat.stop}>
              Stop
            </Button>
            <span className="flex items-center gap-1.5 text-xs text-muted" role="status">
              <Spinner className="size-3.5" /> {chat.fetching ? "Fetching the repository…" : "Thinking…"} <Elapsed />
            </span>
          </>
        )}
      </div>
    </div>
  );
}
