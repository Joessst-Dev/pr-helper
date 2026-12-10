import { useEffect, useState } from "react";
import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowLeft, ExternalLink, Search, TriangleAlert } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import clsx from "clsx";
import { api, errorMessage } from "../lib/api";
import type { FileChange } from "../lib/bindings/FileChange";
import type { RegistryHit } from "../lib/bindings/RegistryHit";
import type { RegistryPreview } from "../lib/bindings/RegistryPreview";
import type { RegistryPreviewFile } from "../lib/bindings/RegistryPreviewFile";
import type { Skill } from "../lib/bindings/Skill";
import { Badge, Button, Card, ErrorBanner, Field, Input, Spinner } from "./ui";

const INFLUENCE_NOTE =
  "A skill is instructions for the reviewer and can influence its findings and verdict, including auto-approval. Read it before you accept it.";

function useDebounced(value: string, ms: number) {
  const [debounced, setDebounced] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setDebounced(value), ms);
    return () => clearTimeout(timer);
  }, [value, ms]);
  return debounced;
}

function SkillLink({ source, slug }: { source: string; slug: string }) {
  return (
    <Button
      size="sm"
      variant="ghost"
      title="Open on skills.sh"
      aria-label={`Open ${slug} on skills.sh`}
      onClick={() => openUrl(`https://skills.sh/${source}/${slug}`)}
    >
      <ExternalLink className="size-3.5" />
    </Button>
  );
}

/** One preview, fetched fresh each time it is opened. */
function usePreview(key: string[], fetch: () => Promise<RegistryPreview>) {
  return useQuery({
    queryKey: ["registry-preview", ...key],
    queryFn: fetch,
    staleTime: Infinity,
    gcTime: 0,
    retry: false,
  });
}

const CHANGE_TONE = { added: "ok", changed: "warn", removed: "danger" } as const;

function ChangeBadge({ change }: { change: FileChange | null }) {
  if (!change || change === "unchanged") return null;
  return <Badge tone={CHANGE_TONE[change]}>{change}</Badge>;
}

/** Every file of a skill, as plain text: nothing is rendered, so nothing can hide. */
function SkillFiles({ files }: { files: RegistryPreviewFile[] }) {
  const first =
    files.find((f) => f.path === "SKILL.md" && f.change !== "unchanged") ??
    files.find((f) => f.change && f.change !== "unchanged") ??
    files.find((f) => f.path === "SKILL.md") ??
    files[0];
  const [path, setPath] = useState(first?.path);
  const file = files.find((f) => f.path === path) ?? first;
  if (!file) return null;
  return (
    <div className="space-y-2">
      <div className="text-xs text-muted">
        {files.length} {files.length === 1 ? "file" : "files"}
      </div>
      <div className="max-h-32 overflow-auto rounded-md border border-line">
        {files.map((f) => (
          <button
            key={f.path}
            type="button"
            onClick={() => setPath(f.path)}
            className={clsx(
              "flex w-full items-center gap-2 px-2.5 py-1 text-left font-mono text-[12px]",
              f.path === file.path ? "bg-accent-soft text-accent" : "hover:bg-panel-2",
            )}
          >
            <span className="min-w-0 flex-1 truncate">{f.path}</span>
            <ChangeBadge change={f.change} />
          </button>
        ))}
      </div>
      <pre
        aria-label={file.path}
        className="max-h-96 overflow-auto rounded-md border border-line bg-bg p-3 font-mono text-[12px] break-words whitespace-pre-wrap select-text"
      >
        {file.content}
      </pre>
    </div>
  );
}

function PreviewNotes({ preview }: { preview: RegistryPreview }) {
  return (
    <>
      <p className="text-xs text-muted">{INFLUENCE_NOTE}</p>
      {preview.warnings.length > 0 && (
        <ul className="space-y-1 rounded-md bg-warn-soft px-3 py-2 text-xs text-warn">
          {preview.warnings.map((w) => (
            <li key={w} className="flex items-start gap-2">
              <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
              <span className="break-words">{w}</span>
            </li>
          ))}
        </ul>
      )}
      {preview.skipped.length > 0 && (
        <p className="text-xs break-words text-muted">Not installed: {preview.skipped.join(", ")}</p>
      )}
    </>
  );
}

function InstallForm({
  serverId,
  repo,
  hit,
  preview,
  onInstalled,
}: {
  serverId: string;
  repo: string | null;
  hit: RegistryHit;
  preview: RegistryPreview;
  onInstalled: () => void;
}) {
  const qc = useQueryClient();
  const [name, setName] = useState(preview.name);
  const [description, setDescription] = useState(preview.description);
  const install = useMutation({
    mutationFn: () =>
      api.installRegistrySkill({
        serverId,
        repo,
        source: hit.source,
        slug: hit.slug,
        name,
        description,
        digest: preview.digest,
      }),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["skills", serverId] }),
  });
  return (
    <div className="space-y-3">
      <Field label="Name">
        <Input value={name} onChange={(e) => setName(e.target.value)} />
      </Field>
      <Field label="When to use" hint="Tells the reviewer when this skill is relevant.">
        <Input value={description} onChange={(e) => setDescription(e.target.value)} />
      </Field>
      <PreviewNotes preview={preview} />
      <SkillFiles files={preview.files} />
      {install.error && <ErrorBanner error={errorMessage(install.error)} />}
      <Button
        variant="primary"
        busy={install.isPending}
        // Passed here, not to useMutation: it must not close a draft opened after cancelling.
        onClick={() => install.mutate(undefined, { onSuccess: onInstalled })}
      >
        Install for {repo ?? "all repositories"}
      </Button>
    </div>
  );
}

function HitPreview({
  serverId,
  repo,
  hit,
  onBack,
  onInstalled,
}: {
  serverId: string;
  repo: string | null;
  hit: RegistryHit;
  onBack: () => void;
  onInstalled: () => void;
}) {
  const preview = usePreview([hit.source, hit.slug], () => api.previewRegistrySkill(hit.source, hit.slug));
  return (
    <div className="space-y-3">
      <div className="flex items-center gap-2">
        <Button size="sm" variant="ghost" onClick={onBack}>
          <ArrowLeft className="size-3.5" /> Results
        </Button>
        <span className="min-w-0 truncate font-mono text-xs">
          {hit.source}/{hit.slug}
        </span>
        <SkillLink source={hit.source} slug={hit.slug} />
      </div>
      {preview.isPending && <Spinner />}
      {preview.error && <ErrorBanner error={errorMessage(preview.error)} />}
      {preview.data && (
        <InstallForm serverId={serverId} repo={repo} hit={hit} preview={preview.data} onInstalled={onInstalled} />
      )}
    </div>
  );
}

/** Search skills.sh, preview a result and install it. */
export function RegistrySearch({
  serverId,
  repo,
  onInstalled,
}: {
  serverId: string;
  repo: string | null;
  onInstalled: () => void;
}) {
  const [text, setText] = useState("");
  const [selected, setSelected] = useState<RegistryHit | null>(null);
  const query = useDebounced(text.trim(), 300);
  const results = useQuery({
    queryKey: ["registry-search", query],
    queryFn: () => api.searchRegistrySkills(query),
    enabled: query.length >= 2,
    staleTime: 5 * 60_000,
    placeholderData: keepPreviousData,
  });
  // The previous results stay around while the query is off, so hide them for a short query.
  const hits = query.length >= 2 ? results.data : undefined;

  if (selected) {
    return (
      <HitPreview
        serverId={serverId}
        repo={repo}
        hit={selected}
        onBack={() => setSelected(null)}
        onInstalled={onInstalled}
      />
    );
  }
  return (
    <div className="space-y-2">
      <div className="relative">
        <Search className="absolute top-2 left-2.5 size-4 text-muted" />
        <Input
          autoFocus
          aria-label="Search skills.sh"
          placeholder="Search skills.sh, e.g. code review"
          className="pl-8"
          value={text}
          onChange={(e) => setText(e.target.value)}
        />
      </div>
      <p className="text-[11px] text-muted">Only your search text is sent to skills.sh.</p>
      {results.error && <ErrorBanner error={errorMessage(results.error)} />}
      {results.isFetching && <Spinner />}
      {hits?.length === 0 && <p className="text-xs text-muted">No skills found.</p>}
      {hits && hits.length > 0 && (
        <div className="max-h-80 divide-y divide-line overflow-auto rounded-md border border-line">
          {hits.map((hit) => (
            <div key={`${hit.source}/${hit.slug}`} className="flex items-center gap-2 pr-1 hover:bg-panel-2">
              <button type="button" className="min-w-0 flex-1 px-3 py-1.5 text-left" onClick={() => setSelected(hit)}>
                <div className="truncate font-medium">{hit.name}</div>
                <div className="truncate text-xs text-muted">
                  {hit.source} · {hit.installs.toLocaleString("en-US")} installs
                </div>
              </button>
              <SkillLink source={hit.source} slug={hit.slug} />
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

/** Compares an installed skill with its current version and replaces it on request. */
export function RegistryUpdate({ skill, onClose }: { skill: Skill; onClose: () => void }) {
  const qc = useQueryClient();
  const origin = skill.registry!;
  const preview = usePreview([skill.id], () => api.previewRegistryUpdate(skill.id));
  const update = useMutation({
    mutationFn: (digest: string) => api.updateRegistrySkill(skill.id, digest),
    onSuccess: () => qc.invalidateQueries({ queryKey: ["skills", skill.serverId] }),
  });
  const upToDate = preview.data?.digest === origin.digest;
  return (
    <Card className="space-y-3 p-5">
      <div className="font-medium">Update for {skill.name}</div>
      {preview.isPending && <Spinner />}
      {preview.error && <ErrorBanner error={errorMessage(preview.error)} />}
      {preview.data && upToDate && <p className="text-xs text-muted">Up to date.</p>}
      {preview.data && !upToDate && (
        <>
          <p className="text-xs break-words text-muted">
            A different version is available. Your name and description are kept. The new description is:{" "}
            {preview.data.description || "(none)"}
          </p>
          <PreviewNotes preview={preview.data} />
          <SkillFiles files={preview.data.files} />
        </>
      )}
      {update.error && <ErrorBanner error={errorMessage(update.error)} />}
      <div className="flex gap-2">
        {preview.data && !upToDate && (
          <Button variant="primary" busy={update.isPending} onClick={() => update.mutate(preview.data.digest, { onSuccess: onClose })}>
            Replace installed version
          </Button>
        )}
        <Button variant="ghost" onClick={onClose}>
          Close
        </Button>
      </div>
    </Card>
  );
}
