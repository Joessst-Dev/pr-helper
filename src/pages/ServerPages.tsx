import { Fragment, useEffect, useState } from "react";
import { useNavigate, useParams } from "react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { FolderOpen, Plus, Trash2 } from "lucide-react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { api, errorMessage } from "../lib/api";
import type { ProviderKind } from "../lib/bindings/ProviderKind";
import type { RegistryRef } from "../lib/bindings/RegistryRef";
import type { Server } from "../lib/bindings/Server";
import type { SettingsOverrides } from "../lib/bindings/SettingsOverrides";
import type { Skill } from "../lib/bindings/Skill";
import { EMPTY_OVERRIDES } from "../lib/settings";
import { RegistrySearch, RegistryUpdate } from "../components/RegistrySkills";
import { SkillChat } from "../components/SkillChat";
import { splitFrontmatter } from "../lib/skillText";
import type { SkillProposal } from "../lib/bindings/SkillProposal";
import { SettingsForm } from "../components/SettingsForm";
import { useTicketSources } from "../components/TicketSources";
import { Badge, Button, Card, ErrorBanner, Field, Input, PageHeader, Segmented, Select, Spinner, TextArea } from "../components/ui";

const URL_HINT: Record<ProviderKind, string> = {
  github: "https://github.com, or your GitHub Enterprise URL (https://ghe.example.com)",
  gitlab: "https://gitlab.com, or your self-managed GitLab URL",
};

const TOKEN_HINT: Record<ProviderKind, string> = {
  github: "Personal access token with repo and read:org scopes (fine-grained: pull requests read & write, contents read).",
  gitlab: "Personal access token with the api scope.",
};

const SCOPE_HINT: Record<ProviderKind, string> = {
  github: "Search qualifiers limiting \"All visible\", e.g. org:acme repo:acme/app. Empty = your account and all your orgs.",
  gitlab: "Comma separated group paths for \"All visible\", e.g. platform, team/backend. Required for that filter.",
};

function ConnectionForm({ server, onSaved }: { server?: Server; onSaved: (s: Server) => void }) {
  const qc = useQueryClient();
  const [kind, setKind] = useState<ProviderKind>(server?.kind ?? "github");
  const [name, setName] = useState(server?.name ?? "");
  const [baseUrl, setBaseUrl] = useState(server?.baseUrl ?? "");
  const [token, setToken] = useState("");
  const [scope, setScope] = useState(server?.prScope ?? "");

  const save = useMutation({
    mutationFn: () =>
      api.saveServer(server?.id ?? null, {
        kind,
        name,
        baseUrl: baseUrl || (kind === "github" ? "https://github.com" : "https://gitlab.com"),
        prScope: scope || null,
        token: token || null,
      }),
    onSuccess: (s) => {
      qc.invalidateQueries({ queryKey: ["servers"] });
      setToken("");
      onSaved(s);
    },
  });

  return (
    <form
      className="max-w-xl space-y-4"
      onSubmit={(e) => {
        e.preventDefault();
        save.mutate();
      }}
    >
      <Field label="Provider">
        <Segmented
          value={kind}
          onChange={setKind}
          options={[
            { value: "github", label: "GitHub" },
            { value: "gitlab", label: "GitLab" },
          ]}
        />
      </Field>
      <Field label="Name">
        <Input required value={name} onChange={(e) => setName(e.target.value)} placeholder="Work GitLab" />
      </Field>
      <Field label="Server URL" hint={URL_HINT[kind]}>
        <Input
          value={baseUrl}
          onChange={(e) => setBaseUrl(e.target.value)}
          placeholder={kind === "github" ? "https://github.com" : "https://gitlab.com"}
        />
      </Field>
      <Field label="Access token" hint={`${TOKEN_HINT[kind]} Stored in your system keychain.`}>
        <Input
          type="password"
          autoComplete="off"
          value={token}
          onChange={(e) => setToken(e.target.value)}
          placeholder={server ? "Leave empty to keep the stored token" : ""}
          required={!server}
        />
      </Field>
      <Field label="Scope (optional)" hint={SCOPE_HINT[kind]}>
        <Input value={scope} onChange={(e) => setScope(e.target.value)} />
      </Field>
      {save.error && <ErrorBanner error={errorMessage(save.error)} />}
      <div className="flex items-center gap-3">
        <Button type="submit" variant="primary" busy={save.isPending}>
          {server ? "Save connection" : "Connect"}
        </Button>
        {server?.username && <span className="text-xs text-muted">Connected as {server.username}</span>}
      </div>
    </form>
  );
}

export function ServerFormPage() {
  const navigate = useNavigate();
  return (
    <div>
      <PageHeader title="Add server" subtitle="Connect a GitHub or GitLab account. The token is verified before saving." />
      <div className="px-6 py-5">
        <ConnectionForm onSaved={(s) => navigate(`/servers/${s.id}`)} />
      </div>
    </div>
  );
}

type Tab = "connection" | "review" | "repos" | "skills";

export function ServerSettingsPage() {
  const { serverId = "" } = useParams();
  // Keyed so switching servers starts from fresh form state instead of the previous server's.
  return <ServerSettings key={serverId} serverId={serverId} />;
}

function ServerSettings({ serverId }: { serverId: string }) {
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [tab, setTab] = useState<Tab>("review");
  // The skills tab stays mounted once opened, so a draft and its AI chat survive a tab switch.
  const [skillsOpened, setSkillsOpened] = useState(false);
  const servers = useQuery({ queryKey: ["servers"], queryFn: api.listServers });
  const server = servers.data?.find((s) => s.id === serverId);

  const remove = useMutation({
    mutationFn: () => api.deleteServer(serverId),
    onSuccess: () => {
      // Drop it from the cache before navigating, so Home can't redirect back to it.
      qc.setQueryData<Server[]>(["servers"], (list) => list?.filter((s) => s.id !== serverId));
      qc.invalidateQueries({ queryKey: ["servers"] });
      qc.invalidateQueries({ queryKey: ["tracked"] });
      navigate("/");
    },
  });

  if (servers.isLoading) return <Spinner className="m-8" />;
  if (!server) return <ErrorBanner error="Server not found" />;

  return (
    <div>
      <PageHeader
        title={`${server.name} settings`}
        subtitle={server.baseUrl}
        actions={
          <Button
            variant="danger"
            busy={remove.isPending}
            onClick={() => {
              if (confirm(`Remove ${server.name}? Its review history and skills are deleted too.`)) remove.mutate();
            }}
          >
            <Trash2 className="size-3.5" /> Remove server
          </Button>
        }
      />
      {remove.error && (
        <div className="px-6 pt-3">
          <ErrorBanner error={errorMessage(remove.error)} />
        </div>
      )}
      <div className="px-6 py-4">
        <Segmented
          value={tab}
          onChange={(t) => {
            setTab(t);
            if (t === "skills") setSkillsOpened(true);
          }}
          options={[
            { value: "review", label: "Review settings" },
            { value: "repos", label: "Repository overrides" },
            { value: "skills", label: "Skills" },
            { value: "connection", label: "Connection" },
          ]}
        />
      </div>
      <div className="px-6 pb-10">
        {tab === "connection" && <ConnectionForm server={server} onSaved={() => {}} />}
        {tab === "review" && <ServerReviewSettings server={server} />}
        {tab === "repos" && <RepoOverrides serverId={server.id} />}
        {skillsOpened && (
          <div hidden={tab !== "skills"}>
            <SkillsEditor serverId={server.id} />
          </div>
        )}
      </div>
    </div>
  );
}

function SaveBar({ dirty, busy, error, onSave }: { dirty: boolean; busy: boolean; error: unknown; onSave: () => void }) {
  return (
    <div className="mt-4 flex items-center gap-3">
      <Button variant="primary" disabled={!dirty} busy={busy} onClick={onSave}>
        Save
      </Button>
      {error ? <span className="text-xs text-danger">{errorMessage(error)}</span> : null}
    </div>
  );
}

function ServerReviewSettings({ server }: { server: Server }) {
  const qc = useQueryClient();
  const [value, setValue] = useState<SettingsOverrides>(server.settings);
  useEffect(() => setValue(server.settings), [server.settings]);
  const inherited = useQuery({
    queryKey: ["inherited", server.id, null],
    queryFn: () => api.inheritedSettings(server.id, null),
  });
  const ticketSources = useTicketSources();
  const save = useMutation({
    mutationFn: () => api.saveServerSettings(server.id, value),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["servers"] });
      // Repository overrides show these values as "inherited".
      qc.invalidateQueries({ queryKey: ["inherited", server.id] });
    },
  });
  return (
    <Card className="max-w-3xl px-5 py-2">
      <SettingsForm value={value} inherited={inherited.data} ticketSources={ticketSources.data} onChange={setValue} />
      <SaveBar
        dirty={JSON.stringify(value) !== JSON.stringify(server.settings)}
        busy={save.isPending}
        error={save.error}
        onSave={() => save.mutate()}
      />
      <div className="h-3" />
    </Card>
  );
}

function RepoOverrides({ serverId }: { serverId: string }) {
  const qc = useQueryClient();
  const list = useQuery({ queryKey: ["repo-settings", serverId], queryFn: () => api.listRepoSettings(serverId) });
  const inherited = useQuery({
    queryKey: ["inherited", serverId, "repo"],
    queryFn: () => api.inheritedSettings(serverId, "*"),
  });
  const ticketSources = useTicketSources();
  const [editing, setEditing] = useState<string | null>(null);
  const [newRepo, setNewRepo] = useState("");
  const [value, setValue] = useState<SettingsOverrides>(EMPTY_OVERRIDES);

  const save = useMutation({
    mutationFn: () => api.saveRepoSettings(serverId, editing!, value),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["repo-settings", serverId] });
      setEditing(null);
    },
  });

  const clear = useMutation({
    mutationFn: (repo: string) => api.saveRepoSettings(serverId, repo, EMPTY_OVERRIDES),
    onSettled: () => qc.invalidateQueries({ queryKey: ["repo-settings", serverId] }),
  });

  const edit = (repo: string, settings: SettingsOverrides) => {
    setEditing(repo);
    setValue(settings);
  };

  return (
    <div className="max-w-3xl space-y-4">
      <p className="text-xs text-muted">
        Repository overrides win over the server settings. Use the full path, e.g. acme/app or group/sub/project.
      </p>
      <div className="flex gap-2">
        <Input placeholder="owner/repository" value={newRepo} onChange={(e) => setNewRepo(e.target.value)} />
        <Button
          disabled={!newRepo.trim()}
          onClick={() => {
            edit(newRepo.trim(), list.data?.find((r) => r.repo === newRepo.trim())?.settings ?? EMPTY_OVERRIDES);
            setNewRepo("");
          }}
        >
          <Plus className="size-3.5" /> Add override
        </Button>
      </div>

      {clear.error && <ErrorBanner error={errorMessage(clear.error)} />}
      {list.data?.map((r) => (
        <Card key={r.repo} className="flex items-center justify-between px-4 py-2.5">
          <span className="font-mono text-[13px]">{r.repo}</span>
          <div className="flex gap-2">
            <Button size="sm" onClick={() => edit(r.repo, r.settings)}>
              Edit
            </Button>
            <Button
              size="sm"
              variant="ghost"
              aria-label={`Remove the override for ${r.repo}`}
              title="Remove override"
              busy={clear.isPending && clear.variables === r.repo}
              onClick={() => {
                if (confirm(`Remove the overrides for ${r.repo}?`)) clear.mutate(r.repo);
              }}
            >
              <Trash2 className="size-3.5" />
            </Button>
          </div>
        </Card>
      ))}

      {editing && (
        <Card className="px-5 py-3">
          <div className="mb-1 font-mono text-[13px] font-medium">{editing}</div>
          <SettingsForm value={value} inherited={inherited.data} ticketSources={ticketSources.data} onChange={setValue} />
          <div className="flex gap-2">
            <SaveBar dirty busy={save.isPending} error={save.error} onSave={() => save.mutate()} />
            <Button variant="ghost" className="mt-4" onClick={() => setEditing(null)}>
              Cancel
            </Button>
          </div>
        </Card>
      )}
    </div>
  );
}

interface SkillDraft {
  /** Tells drafts apart, so another one starts with a fresh AI chat. */
  key: string;
  id: string | null;
  repo: string;
  name: string;
  description: string;
  path: string;
  content: string;
  enabled: boolean;
  /** Set when editing a skills.sh skill: only its details can change. */
  registry: RegistryRef | null;
  /** The new skill comes from a skills.sh search. */
  searching: boolean;
}

const SKILL_TEMPLATE = `When reviewing, check that:
-
`;

export function SkillsEditor({ serverId }: { serverId: string }) {
  const qc = useQueryClient();
  const skills = useQuery({ queryKey: ["skills", serverId], queryFn: () => api.listSkills(serverId) });
  const [draft, setDraft] = useState<SkillDraft | null>(null);
  const [updating, setUpdating] = useState<string | null>(null);

  const save = useMutation({
    mutationFn: () =>
      api.saveSkill(draft!.id, {
        serverId,
        repo: draft!.repo.trim() || null,
        name: draft!.name,
        description: draft!.description,
        path: draft!.path.trim() || null,
        content: draft!.path.trim() || draft!.registry ? null : draft!.content,
        enabled: draft!.enabled,
      }),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["skills", serverId] });
      setDraft(null);
    },
  });

  const change = useMutation({
    mutationFn: (fn: () => Promise<unknown>) => fn(),
    onSettled: () => qc.invalidateQueries({ queryKey: ["skills", serverId] }),
  });
  const toggle = (s: Skill) => change.mutate(() => api.saveSkill(s.id, { ...s, enabled: !s.enabled }));

  // Frontmatter the user wrote stays; a proposal never has any.
  const applyProposal = (p: SkillProposal) =>
    setDraft((d) => {
      if (!d) return d;
      const { front } = splitFrontmatter(d.content);
      return {
        ...d,
        content: `${front ? `${front}\n\n` : ""}${p.content}\n`,
        description: p.description || d.description,
        name: d.name.trim() ? d.name : p.name,
      };
    });

  const pickFolder = async () => {
    const dir = await openDialog({ directory: true, title: "Choose a folder containing SKILL.md" });
    if (typeof dir === "string" && draft) {
      const name = dir.split(/[\\/]/).filter(Boolean).pop() ?? "";
      setDraft({ ...draft, path: dir, name: draft.name || name, searching: false });
    }
  };

  return (
    <div className="max-w-3xl space-y-4">
      <p className="text-xs text-muted">
        Skills are handed to the reviewer as a plugin. Server-wide skills apply to every repository; repository
        skills only to that one.
      </p>
      <Button
        onClick={() =>
          setDraft({
            key: crypto.randomUUID(),
            id: null,
            repo: "",
            name: "",
            description: "",
            path: "",
            content: SKILL_TEMPLATE,
            enabled: true,
            registry: null,
            searching: false,
          })
        }
      >
        <Plus className="size-3.5" /> Add skill
      </Button>

      {change.error && <ErrorBanner error={errorMessage(change.error)} />}
      {skills.data?.map((s) => (
        <Fragment key={s.id}>
          <Card className="flex items-center gap-3 px-4 py-2.5">
            <input
              type="checkbox"
              aria-label={`Enable ${s.name}`}
              className="accent-[var(--accent)]"
              checked={s.enabled}
              onChange={() => toggle(s)}
            />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2">
                <span className="font-medium">{s.name}</span>
                <Badge tone={s.repo ? "info" : "neutral"}>{s.repo ?? "all repositories"}</Badge>
                <Badge title={s.registry?.source}>{s.registry ? "skills.sh" : s.path ? "folder" : "inline"}</Badge>
              </div>
              <div className="truncate text-xs text-muted">{s.path ?? s.description}</div>
            </div>
            {s.registry && (
              <Button size="sm" onClick={() => setUpdating(s.id)}>
                Check for update
              </Button>
            )}
            <Button
              size="sm"
              onClick={() =>
                setDraft({
                  key: crypto.randomUUID(),
                  id: s.id,
                  repo: s.repo ?? "",
                  name: s.name,
                  description: s.description,
                  path: s.path ?? "",
                  content: s.content ?? "",
                  enabled: s.enabled,
                  registry: s.registry,
                  searching: false,
                })
              }
            >
              Edit
            </Button>
            <Button
              size="sm"
              variant="ghost"
              aria-label={`Delete skill ${s.name}`}
              title="Delete skill"
              onClick={() => {
                if (confirm(`Delete the skill ${s.name}?`)) change.mutate(() => api.deleteSkill(s.id));
              }}
            >
              <Trash2 className="size-3.5" />
            </Button>
          </Card>
          {updating === s.id && <RegistryUpdate skill={s} onClose={() => setUpdating(null)} />}
        </Fragment>
      ))}

      {draft && (
        <Card className="space-y-3 p-5">
          <div className="grid grid-cols-2 gap-3">
            {!draft.searching && (
              <Field label="Name">
                <Input value={draft.name} onChange={(e) => setDraft({ ...draft, name: e.target.value })} />
              </Field>
            )}
            <Field label="Repository" hint="Empty = all repositories on this server">
              <Input
                placeholder="owner/repository"
                value={draft.repo}
                onChange={(e) => setDraft({ ...draft, repo: e.target.value })}
              />
            </Field>
          </div>
          {!draft.searching && (
            <Field label="When to use" hint="Tells the reviewer when this skill is relevant.">
              <Input value={draft.description} onChange={(e) => setDraft({ ...draft, description: e.target.value })} />
            </Field>
          )}
          {draft.registry ? (
            <p className="text-xs text-muted">
              Installed from skills.sh: <code>{`${draft.registry.source}/${draft.registry.slug}`}</code>
            </p>
          ) : (
            <Field label="Source">
              <Select
                value={draft.searching ? "registry" : draft.path ? "folder" : "inline"}
                onChange={(e) => {
                  if (e.target.value === "folder") pickFolder();
                  else setDraft({ ...draft, path: "", searching: e.target.value === "registry" });
                }}
              >
                <option value="inline">Write it here</option>
                <option value="folder">Use a skill folder (SKILL.md)</option>
                {!draft.id && <option value="registry">Search skills.sh</option>}
              </Select>
            </Field>
          )}
          {draft.searching ? (
            <RegistrySearch serverId={serverId} repo={draft.repo.trim() || null} onInstalled={() => setDraft(null)} />
          ) : draft.registry ? null : draft.path ? (
            <div className="flex items-center gap-2">
              <code className="flex-1 truncate rounded bg-bg px-2 py-1.5 text-xs">{draft.path}</code>
              <Button size="sm" onClick={pickFolder}>
                <FolderOpen className="size-3.5" /> Change
              </Button>
            </div>
          ) : (
            <Field label="SKILL.md" hint="Markdown instructions. Frontmatter is generated from the name and description if you omit it.">
              <TextArea
                rows={10}
                className="font-mono text-[12px]"
                value={draft.content}
                onChange={(e) => setDraft({ ...draft, content: e.target.value })}
              />
            </Field>
          )}
          {!draft.registry && (
            <div hidden={draft.searching || !!draft.path}>
              <SkillChat key={draft.key} serverId={serverId} draft={draft} onApply={applyProposal} />
            </div>
          )}
          {save.error && <ErrorBanner error={errorMessage(save.error)} />}
          <div className="flex gap-2">
            {!draft.searching && (
              <Button variant="primary" busy={save.isPending} onClick={() => save.mutate()}>
                Save skill
              </Button>
            )}
            <Button variant="ghost" onClick={() => setDraft(null)}>
              Cancel
            </Button>
          </div>
        </Card>
      )}
    </div>
  );
}
