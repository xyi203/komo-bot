import { editMemory, isApiError, keys, ownerKey, putDocument, restoreDocument, useDocument, useDocuments, useRevision, useRevisions, type DocOwner } from "@komo/api";
import type { BotMemoryEdit, DocumentRevisionView } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { Icon } from "@/components/icon";
import { BlockError, EmptyFrame, SkeletonRows } from "@/components/page";
import { Button } from "@/components/ui/button";
import { serverText } from "@/features/items/model";
import { FormError, Hint, Input, listClass, Notice, rowClass, Section, Textarea, TextButton } from "@/features/items/parts";
import { errorText } from "@/lib/errors";
import { formatRelative } from "@/lib/format";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

// bot 的文档与共享记忆（docs/memory-redesign.md §9）：MEMORY.md 逐行改（带日期、用户决定、来源、到期的标签），
// SOUL.md 与主题整份改（带期望 revision，bot 中途改过就提示），每份文档都能看修订历史、恢复任一版。
// bot 资料页与设置里的「共享记忆」共用这里。

/** `MEMORY.md` 里的一行是"一件事"：非空、不是标题（同 Gateway 的 `is_item`）；标题只是排版。 */
/** 决定标记：新写的是「（用户决定）」，旧行是「（主人决定）」。 */
const DECIDED = /（(?:用户|主人)决定）/;

export const isItem = (line: string) => line.trim() !== "" && !line.trim().startsWith("#");

/** 一行事实拆成正文与标签：行首日期、`（用户决定）`（2026-12-10 前写作 `（主人决定）`，两种都认）、`· from:`、`· until:`（同 Gateway 的行格式，§3）。 */
export function parseFact(line: string) {
  let text = line.trim().replace(/^- /, "");
  const date = /^\d{4}-\d{2}-\d{2}/.exec(text)?.[0];
  if (date) text = text.slice(date.length).trim();
  const until = /\s*·\s*until:\s*(\d{4}-\d{2}-\d{2})/.exec(text);
  if (until) text = text.replace(until[0], "");
  const from = /\s*·\s*from:\s*([^·]+)/.exec(text);
  if (from) text = text.replace(from[0], "");
  const decided = DECIDED.exec(text);
  if (decided) text = text.replace(decided[0], "");
  return { date, text: text.trim(), decided: decided !== null, from: from?.[1]?.trim(), until: until?.[1] };
}

const tagClass = "rounded-full bg-raised px-1.5 text-small leading-5 text-muted shadow-ring";

/** 一行事实的显示：正文在前，日期与标签小字跟在后面。 */
export function FactText({ line }: { line: string }) {
  const fact = parseFact(line);
  return (
    <span className="leading-6 [overflow-wrap:anywhere]">
      {fact.text}
      <span className="ml-2 inline-flex flex-wrap items-center gap-1 align-[1px]">
        {fact.decided && <span className={tagClass}>{m.mem_tag_decided()}</span>}
        {fact.from && <span className={tagClass}>{m.mem_tag_from({ who: fact.from })}</span>}
        {fact.until && <span className={tagClass}>{m.mem_tag_until({ date: fact.until })}</span>}
        {fact.date && <span className="text-small text-faint tabular-nums">{fact.date}</span>}
      </span>
    </span>
  );
}

function useRefreshDocs(owner: DocOwner) {
  const queryClient = useQueryClient();
  return () => queryClient.invalidateQueries({ queryKey: keys.docs(ownerKey(owner)) });
}

/** `MEMORY.md`（bot 的或共享的）：逐行改、加一行、用量、历史。 */
export function MemoryDoc({ owner, title, hint }: { owner: DocOwner; title: string; hint?: string }) {
  const doc = useDocument(owner, "MEMORY.md");
  const refresh = useRefreshDocs(owner);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [adding, setAdding] = useState("");

  const apply = async (edit: BotMemoryEdit): Promise<boolean> => {
    setBusy(true);
    setFail("");
    try {
      await editMemory(owner, edit);
      await refresh();
      setBusy(false);
      return true;
    } catch (error) {
      setFail(serverText(error));
      // 文档在这期间被 bot 自己改过：重取，让列表跟上
      void refresh();
      setBusy(false);
      return false;
    }
  };

  const content = doc.data?.content ?? "";
  const lines = content.split("\n");
  const items = lines.filter(isItem).length;
  const usage = doc.data?.limit ? m.mem_usage({ bytes: new TextEncoder().encode(content).length, limit: doc.data.limit }) : undefined;
  return (
    <Section title={title} count={doc.data ? items : undefined} action={usage && <span className="text-small text-muted tabular-nums">{usage}</span>}>
      {hint && <Hint className="mt-0 mb-2">{hint}</Hint>}
      {doc.isError ? (
        <BlockError message={m.mem_doc_error({ message: errorText(doc.error) })} onRetry={() => void doc.refetch()} />
      ) : !doc.data ? (
        <SkeletonRows count={3} className="h-9" />
      ) : (
        <>
          {items === 0 && <EmptyFrame>{m.bots_memory_empty()}</EmptyFrame>}
          <ul className={cn(listClass, "m-0 list-none p-0")}>
            {lines.map((line, index) =>
              isItem(line) ? (
                <MemoryLine key={`${index}:${line}`} line={line.trim()} busy={busy} onForget={() => apply({ op: "forget", line: line.trim() })} onReplace={(text) => apply({ op: "replace", line: line.trim(), text })} />
              ) : line.trim() ? (
                <li key={`${index}:${line}`} className="list-none pt-3 pb-1 text-small font-semibold text-muted">
                  {line.trim().replace(/^#+\s*/, "")}
                </li>
              ) : null,
            )}
          </ul>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              if (adding.trim() && !busy) void apply({ op: "add", text: adding.trim() }).then((ok) => ok && setAdding(""));
            }}
            className="mt-3 flex gap-2"
          >
            <Input value={adding} maxLength={500} onChange={(event) => setAdding(event.target.value)} placeholder={m.bots_memory_add_placeholder()} aria-label={m.bots_memory_add()} />
            <Button type="submit" disabled={busy || !adding.trim()}>
              {m.bots_memory_add()}
            </Button>
          </form>
          {fail && <FormError>{fail}</FormError>}
          <History owner={owner} path="MEMORY.md" current={doc.data.revision} />
        </>
      )}
    </Section>
  );
}

function MemoryLine({ line, busy, onForget, onReplace }: { line: string; busy: boolean; onForget: () => Promise<boolean>; onReplace: (text: string) => Promise<boolean> }) {
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(line);
  const [sure, setSure] = useState(false);
  if (editing) {
    return (
      <li className={cn(rowClass, "list-none")}>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            if (text.trim() && text.trim() !== line && !busy) void onReplace(text.trim()).then((ok) => ok && setEditing(false));
          }}
          className="flex gap-2"
        >
          <Input value={text} maxLength={500} autoFocus onChange={(event) => setText(event.target.value)} aria-label={m.bots_memory_edit()} />
          <Button type="submit" variant="primary" disabled={busy || !text.trim() || text.trim() === line}>
            {m.matter_save()}
          </Button>
          <Button
            onClick={() => {
              setText(line);
              setEditing(false);
            }}
          >
            {m.cancel()}
          </Button>
        </form>
      </li>
    );
  }
  return (
    <li className={cn(rowClass, "grid list-none grid-cols-[minmax(0,1fr)_auto] items-start gap-x-3")}>
      <FactText line={line} />
      <span className="flex items-center gap-3 pt-0.5">
        <TextButton tone="quiet" disabled={busy} onClick={() => setEditing(true)}>
          {m.bots_memory_edit()}
        </TextButton>
        <TextButton
          tone="danger"
          disabled={busy}
          onClick={() => {
            if (sure) void onForget();
            else setSure(true);
          }}
          onBlur={() => setSure(false)}
        >
          {sure ? m.bots_memory_forget_sure() : m.bots_memory_forget()}
        </TextButton>
      </span>
    </li>
  );
}

/**
 * 整份改的一份文档（SOUL.md、主题）：存时带打开时的 revision，bot 中途改过就 409，提示看一下再存；
 * 第二次点保存不带期望值，直接覆盖（OpenBot 的做法）。
 */
export function WholeDocEditor({ owner, path, label, placeholder, rows = 8 }: { owner: DocOwner; path: string; label: string; placeholder?: string; rows?: number }) {
  const doc = useDocument(owner, path);
  const refresh = useRefreshDocs(owner);
  const loaded = doc.data?.content;
  const [text, setText] = useState<string | undefined>(undefined);
  const [base, setBase] = useState<number | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const [conflict, setConflict] = useState(false);
  const [saved, setSaved] = useState(false);
  const value = text ?? loaded ?? "";
  const dirty = loaded !== undefined && value.trimEnd() !== loaded.trimEnd();

  const save = async (event: FormEvent) => {
    event.preventDefault();
    if (!dirty || busy) return;
    setBusy(true);
    setFail("");
    setSaved(false);
    try {
      await putDocument(owner, path, { text: value, expected: conflict ? undefined : (base ?? doc.data?.revision) });
      await refresh();
      setText(undefined);
      setBase(undefined);
      setConflict(false);
      setSaved(true);
    } catch (error) {
      if (isApiError(error) && error.status === 409) {
        setConflict(true);
        void refresh();
      } else {
        setFail(m.bots_save_error({ message: serverText(error) }));
      }
    }
    setBusy(false);
  };

  if (doc.isError) return <BlockError message={m.mem_doc_error({ message: errorText(doc.error) })} onRetry={() => void doc.refetch()} />;
  if (loaded === undefined) return <SkeletonRows count={2} className="h-9" />;
  return (
    <form onSubmit={(event) => void save(event)}>
      <Textarea
        aria-label={label}
        value={value}
        rows={rows}
        maxLength={64000}
        onChange={(event) => {
          if (text === undefined) setBase(doc.data?.revision);
          setText(event.target.value);
          setSaved(false);
        }}
        className="font-mono text-label"
        placeholder={placeholder}
      />
      {conflict && <FormError>{m.mem_conflict()}</FormError>}
      {fail && <FormError>{fail}</FormError>}
      {saved && !dirty && <Notice>{m.bots_saved()}</Notice>}
      {dirty && (
        <div className="mt-3 flex gap-2">
          <Button type="submit" variant="primary" disabled={busy}>
            {busy ? m.goal_schedule_saving() : m.matter_save()}
          </Button>
          <Button
            onClick={() => {
              setText(undefined);
              setConflict(false);
            }}
          >
            {m.bots_discard()}
          </Button>
        </div>
      )}
      <History owner={owner} path={path} current={doc.data?.revision ?? 0} />
    </form>
  );
}

const AUTHORS: Record<string, () => string> = {
  owner: () => m.mem_author_owner(),
  model: () => m.mem_author_model(),
  tidy_up: () => m.mem_author_tidy_up(),
  system: () => m.mem_author_system(),
};

/** 一份文档的修订历史：点开才取；每一版看正文、恢复成新的一版（带期望 revision）。 */
export function History({ owner, path, current }: { owner: DocOwner; path: string; current: number }) {
  const [open, setOpen] = useState(false);
  const revisions = useRevisions(owner, path, open);
  const [viewing, setViewing] = useState<number | null>(null);
  if (current === 0) return null;
  return (
    <div className="mt-3">
      <TextButton tone="quiet" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        {open ? m.mem_hide() : m.mem_history()}
      </TextButton>
      {open &&
        (revisions.isError ? (
          <BlockError message={m.mem_history_error({ message: errorText(revisions.error) })} onRetry={() => void revisions.refetch()} />
        ) : !revisions.data ? (
          <SkeletonRows count={2} className="h-7" />
        ) : (
          <ul className={cn(listClass, "m-0 mt-2 list-none p-0")}>
            {revisions.data.revisions.map((revision) => (
              <RevisionRow key={revision.revision} owner={owner} path={path} revision={revision} current={current} open={viewing === revision.revision} onToggle={() => setViewing((v) => (v === revision.revision ? null : revision.revision))} />
            ))}
          </ul>
        ))}
    </div>
  );
}

function RevisionRow({ owner, path, revision, current, open, onToggle }: { owner: DocOwner; path: string; revision: DocumentRevisionView; current: number; open: boolean; onToggle: () => void }) {
  const body = useRevision(owner, path, open ? revision.revision : null);
  const refresh = useRefreshDocs(owner);
  const [busy, setBusy] = useState(false);
  const [fail, setFail] = useState("");
  const restore = async () => {
    setBusy(true);
    setFail("");
    try {
      await restoreDocument(owner, path, { revision: revision.revision, expected: current });
      await refresh();
    } catch (error) {
      setFail(serverText(error));
      void refresh();
    }
    setBusy(false);
  };
  return (
    <li className={cn(rowClass, "list-none")}>
      <button type="button" onClick={onToggle} aria-expanded={open} className="grid w-full cursor-pointer grid-cols-[auto_minmax(0,1fr)_auto] gap-x-3 text-left text-label">
        <span className="text-muted tabular-nums">{m.mem_revision({ n: revision.revision })}</span>
        <span className="truncate">
          {(AUTHORS[revision.author] ?? (() => revision.author))()} · {revision.reason}
        </span>
        <span className="text-small text-muted">{formatRelative(revision.created_at)}</span>
      </button>
      {open && (
        <div className="mt-2">
          {body.data ? <pre className="max-h-64 overflow-auto rounded-control bg-raised p-2 font-mono text-small leading-5 whitespace-pre-wrap shadow-ring">{body.data.content || " "}</pre> : <SkeletonRows count={2} className="h-6" />}
          {revision.revision !== current && (
            <Button className="mt-2" disabled={busy} onClick={() => void restore()}>
              {m.mem_restore()}
            </Button>
          )}
          {fail && <FormError>{fail}</FormError>}
        </div>
      )}
    </li>
  );
}

/** 共享记忆在 bot 资料页上：折叠的一行，展开只读，去设置里改。 */
export function SharedSummary({ onEdit }: { onEdit: () => void }) {
  const doc = useDocument("shared", "MEMORY.md");
  const [open, setOpen] = useState(false);
  const lines = (doc.data?.content ?? "").split("\n").filter(isItem);
  return (
    <div className="mb-3 rounded-control px-3 py-2 shadow-ring">
      <div className="flex items-center gap-3">
        <button type="button" className="cursor-pointer text-left text-label font-medium" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
          {m.mem_shared_title({ count: lines.length })} <Icon name="right" className={open ? "inline-block size-3.5 rotate-90 align-[-3px] transition-transform" : "inline-block size-3.5 align-[-3px] transition-transform"} />
        </button>
        <TextButton tone="quiet" className="ml-auto" onClick={onEdit}>
          {m.mem_shared_edit()}
        </TextButton>
      </div>
      {open &&
        (lines.length === 0 ? (
          <p className="mt-2 text-label text-muted">{m.mem_shared_empty()}</p>
        ) : (
          <ul className="m-0 mt-2 list-none space-y-1 p-0 text-label">
            {lines.map((line, index) => (
              <li key={`${index}:${line}`}>
                <FactText line={line} />
              </li>
            ))}
          </ul>
        ))}
    </div>
  );
}

/** 用到时查：主题文档（点开看、改）与换掉的行（archive，只读）。 */
export function OnDemandSection({ owner }: { owner: DocOwner }) {
  const docs = useDocuments(owner);
  const [open, setOpen] = useState<string | null>(null);
  const topics = (docs.data?.documents ?? []).filter((doc) => doc.path.startsWith("memory/") && doc.path !== "memory/archive.md");
  const archive = (docs.data?.documents ?? []).find((doc) => doc.path === "memory/archive.md");
  return (
    <Section title={m.mem_on_demand()}>
      <Hint className="mt-0 mb-2">{m.mem_on_demand_hint()}</Hint>
      {docs.isError ? (
        <BlockError message={m.mem_doc_error({ message: errorText(docs.error) })} onRetry={() => void docs.refetch()} />
      ) : !docs.data ? (
        <SkeletonRows count={2} className="h-9" />
      ) : (
        <ul className={cn(listClass, "m-0 list-none p-0")}>
          {topics.length === 0 && <li className="list-none py-2 text-label text-muted">{m.mem_topics_empty()}</li>}
          {topics.map((doc) => {
            const name = doc.path.slice("memory/".length, -".md".length);
            const expanded = open === doc.path;
            return (
              <li key={doc.path} className={cn(rowClass, "list-none")}>
                <button type="button" className="grid w-full cursor-pointer grid-cols-[auto_minmax(0,1fr)_auto] gap-x-3 text-left text-label" aria-expanded={expanded} onClick={() => setOpen(expanded ? null : doc.path)}>
                  <span className="font-medium">{name}</span>
                  <span className="truncate text-muted">{doc.title.replace(/^#+\s*/, "")}</span>
                  <span className="text-small text-muted tabular-nums">{m.mem_topic_bytes({ bytes: doc.bytes })}</span>
                </button>
                {expanded && (
                  <div className="mt-2">
                    <WholeDocEditor owner={owner} path={doc.path} label={doc.path} rows={10} />
                  </div>
                )}
              </li>
            );
          })}
          {archive && <ArchiveRow owner={owner} open={open === archive.path} onToggle={() => setOpen(open === archive.path ? null : archive.path)} />}
        </ul>
      )}
    </Section>
  );
}

function ArchiveRow({ owner, open, onToggle }: { owner: DocOwner; open: boolean; onToggle: () => void }) {
  const doc = useDocument(owner, "memory/archive.md");
  const lines = (doc.data?.content ?? "").split("\n").filter((line) => line.trim());
  return (
    <li className={cn(rowClass, "list-none")}>
      <button type="button" className="grid w-full cursor-pointer grid-cols-[auto_minmax(0,1fr)] gap-x-3 text-left text-label" aria-expanded={open} onClick={onToggle}>
        <span className="font-medium">{m.mem_archive()}</span>
        <span className="text-muted">{m.mem_archive_count({ count: lines.length })}</span>
      </button>
      {open && (
        <div className="mt-2">
          <pre className="max-h-72 overflow-auto rounded-control bg-raised p-2 font-mono text-small leading-5 whitespace-pre-wrap shadow-ring">{doc.data?.content || m.mem_archive_empty()}</pre>
          <History owner={owner} path="memory/archive.md" current={doc.data?.revision ?? 0} />
        </div>
      )}
    </li>
  );
}
