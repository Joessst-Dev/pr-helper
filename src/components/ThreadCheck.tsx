import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { CheckCheck } from "lucide-react";
import { api, errorMessage } from "../lib/api";
import type { ThreadAssessment } from "../lib/bindings/ThreadAssessment";
import type { ThreadCheck as Check } from "../lib/bindings/ThreadCheck";
import type { ThreadResolution } from "../lib/bindings/ThreadResolution";
import type { ThreadVerdict } from "../lib/bindings/ThreadVerdict";
import type { ThreadWarning } from "../lib/bindings/ThreadWarning";
import { formatCost } from "../lib/format";
import { ThreadCard, usePrComments } from "./ExistingComments";
import { Badge, Button, ErrorBanner } from "./ui";

type Props = { serverId: string; projectId: string; number: number };

/** The cached check. Resolved threads leave `verdicts`; `resolved` counts them, so reopening the page still says so. */
type Cached = Check & { resolved?: number };

const ASSESSMENT: Record<ThreadAssessment, { label: string; tone: "ok" | "warn" | "neutral" }> = {
  fixed: { label: "Fixed", tone: "ok" },
  settled: { label: "Settled", tone: "ok" },
  open: { label: "Still open", tone: "warn" },
  unclear: { label: "Unclear", tone: "neutral" },
};

const WARNING: Record<ThreadWarning, string> = {
  steering: "A reply talks to the check or asks for this thread to be resolved. Read it yourself.",
  hidden_text: "A comment contains text that is not shown. Open it on the forge before resolving.",
  unconfirmed: "Judged settled, but you have not replied since. Make sure you agree.",
};

/** Request ids of running checks, by PR, so Cancel works after the page was left and opened again. */
const running = new Map<string, string>();

const checkKey = ({ serverId, projectId, number }: Props) => ["thread-check", serverId, projectId, number] as const;

/**
 * Lets the agent judge which of the user's open threads have been dealt with, and resolves the
 * ones the user ticks. The reasons are written by a model that read text from anyone on the PR:
 * they are shown as plain text and never posted.
 */
export function ThreadCheck(props: Props) {
  const qc = useQueryClient();
  const key = checkKey(props);
  const runKey = key.join("\u0000");
  const comments = usePrComments(props);
  const check = useQuery<Cached>({
    queryKey: key,
    // No abort signal: a check is paid for, so it finishes when the page is left and the
    // result is there on return. Only the Cancel button stops it.
    queryFn: async () => {
      const id = crypto.randomUUID();
      running.set(runKey, id);
      try {
        return await api.checkMyThreads(props.serverId, props.projectId, props.number, id);
      } finally {
        if (running.get(runKey) === id) running.delete(runKey);
      }
    },
    enabled: false,
    retry: false,
    staleTime: Infinity,
    gcTime: Infinity,
  });
  const [ticked, setTicked] = useState<Record<string, boolean>>({});
  const [results, setResults] = useState<Record<string, ThreadResolution>>({});

  const start = () => {
    setTicked({});
    setResults({});
    void check.refetch();
  };
  const cancel = () => {
    const id = running.get(runKey);
    if (id) void api.cancelThreadCheck(id).catch(() => {});
    running.delete(runKey);
    void qc.cancelQueries({ queryKey: key });
  };

  const data = check.data;
  const isTicked = (v: ThreadVerdict) => ticked[v.thread.id] ?? v.preselected;
  const picked = data?.verdicts.filter(isTicked) ?? [];

  const resolve = useMutation({
    mutationFn: (c: Check) =>
      api.resolveThreads({
        serverId: props.serverId,
        projectId: props.projectId,
        number: props.number,
        headSha: c.headSha,
        threads: c.verdicts.filter(isTicked).map((v) => ({ threadId: v.thread.id, fingerprint: v.fingerprint })),
      }),
    onSuccess: (out) => {
      setResults(Object.fromEntries(out.map((r) => [r.threadId, r])));
      const done = new Set(out.filter((r) => r.status === "resolved").map((r) => r.threadId));
      qc.setQueryData<Cached>(
        key,
        (old) =>
          old && {
            ...old,
            verdicts: old.verdicts.filter((v) => !done.has(v.thread.id)),
            resolved: (old.resolved ?? 0) + old.verdicts.filter((v) => done.has(v.thread.id)).length,
          },
      );
      void qc.invalidateQueries({ queryKey: ["pr-comments", props.serverId, props.projectId, props.number] });
    },
  });

  const mine = comments.data?.threads.filter((t) => t.resolved === false && t.comments[0]?.isMe).length ?? 0;
  if (!data && !check.isFetching && !check.error && mine === 0) return null;

  const resolvedCount = data?.resolved ?? 0;

  return (
    <div className="mb-4 space-y-3 rounded-lg border border-line bg-panel-2 p-3">
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" onClick={start} busy={check.isFetching} disabled={resolve.isPending}>
          <CheckCheck className="size-3.5" />
          {data ? "Check again" : `Check my open threads (${mine})`}
        </Button>
        {check.isFetching && (
          <Button size="sm" variant="ghost" onClick={cancel}>
            Cancel
          </Button>
        )}
        <span className="text-xs text-muted">
          {check.isFetching
            ? "Reading the threads and the code…"
            : "The agent judges which of your threads were dealt with. You pick what gets resolved."}
        </span>
        {data?.costUsd != null && <span className="ml-auto text-xs text-muted">{formatCost(data.costUsd)}</span>}
      </div>

      {check.error && <ErrorBanner error={errorMessage(check.error)} />}

      {data && !check.isFetching && (
        <>
          {data.warning && <ErrorBanner error={data.warning} />}
          {data.verdicts.length === 0 && resolvedCount === 0 && (
            <p className="text-[13px] text-muted">None of your open threads could be checked.</p>
          )}
          {resolvedCount > 0 && (
            <p className="text-[13px] text-ok">
              Resolved {resolvedCount} {resolvedCount === 1 ? "thread" : "threads"}
              {data.verdicts.length === 0 && ". All checked threads are done"}.
            </p>
          )}
          {data.verdicts.map((v) => (
            <VerdictRow
              key={v.thread.id}
              verdict={v}
              ticked={isTicked(v)}
              result={results[v.thread.id]}
              disabled={resolve.isPending}
              onTick={(on) => setTicked((t) => ({ ...t, [v.thread.id]: on }))}
            />
          ))}
          {(data.notChecked > 0 || data.threadsTruncated) && (
            <p className="text-xs text-muted">
              {data.notChecked > 0 &&
                `${data.notChecked} of your open ${data.notChecked === 1 ? "thread was" : "threads were"} not checked: too long, not fully loaded, or you can't resolve ${data.notChecked === 1 ? "it" : "them"}. `}
              {data.threadsTruncated && "The PR has more threads than were loaded."}
            </p>
          )}
          {resolve.error && <ErrorBanner error={errorMessage(resolve.error)} />}
          {data.verdicts.length > 0 && (
            <Button
              variant="primary"
              size="sm"
              disabled={picked.length === 0}
              busy={resolve.isPending}
              onClick={() => resolve.mutate(data)}
            >
              Resolve {picked.length} {picked.length === 1 ? "thread" : "threads"}
            </Button>
          )}
        </>
      )}
    </div>
  );
}

function VerdictRow({
  verdict,
  ticked,
  result,
  disabled,
  onTick,
}: {
  verdict: ThreadVerdict;
  ticked: boolean;
  result?: ThreadResolution;
  disabled: boolean;
  onTick: (on: boolean) => void;
}) {
  const a = ASSESSMENT[verdict.assessment];
  const where = verdict.thread.file ?? "Thread";
  return (
    <div className="space-y-2">
      <div className="flex items-start gap-2 text-[13px]">
        <input
          type="checkbox"
          className="mt-0.5 accent-[var(--accent)]"
          aria-label={`Resolve ${where}${verdict.thread.line != null ? `:${verdict.thread.line}` : ""}`}
          checked={ticked}
          disabled={disabled}
          onChange={(e) => onTick(e.target.checked)}
        />
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <Badge tone={a.tone}>{a.label}</Badge>
            {result && result.status !== "resolved" && (
              <Badge tone={result.status === "failed" ? "danger" : "warn"}>
                {result.status === "failed" ? "Not resolved" : "Skipped"}
              </Badge>
            )}
          </div>
          {/* Model text: plain, never Markdown. */}
          <p className="whitespace-pre-wrap text-fg/85">{verdict.reason}</p>
          {verdict.warnings.map((w) => (
            <p key={w} className="text-xs text-warn">
              {WARNING[w]}
            </p>
          ))}
          {result?.message && <p className="text-xs text-danger">{result.message}</p>}
        </div>
      </div>
      <ThreadCard thread={verdict.thread} />
    </div>
  );
}
