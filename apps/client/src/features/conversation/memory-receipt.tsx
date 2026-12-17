import { editMemory, keys, ownerKey, restoreDocument, type DocOwner } from "@komo/api";
import type { DocumentChange, MemoryLineChange, RunMemoryChanges } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { FactText } from "@/features/bots/memory-docs";
import { serverText } from "@/features/items/model";
import { TextButton } from "@/features/items/parts";
import { m } from "@/paraglide/messages.js";

// 每轮的记忆回执（docs/memory-redesign.md §7）：回复下面折叠一行「记住 2 条 · 改 1 条」，展开逐条，每条可撤销。
// 撤销存成新的一版（带这份文档此刻的 revision 作期望值）；之后又被改过就报冲突，不猜。

const ownerOf = (doc: DocumentChange): DocOwner => (doc.scope === "shared" ? "shared" : { bot: doc.bot });
const docKey = (doc: DocumentChange) => `${doc.scope}:${doc.bot}:${doc.path}`;

function summary(run: RunMemoryChanges): string {
  let added = 0;
  let changed = 0;
  let forgot = 0;
  let shared = 0;
  const parts: string[] = [];
  for (const doc of run.documents) {
    if (doc.path === "MEMORY.md") {
      for (const line of doc.lines) {
        if (doc.scope === "shared") shared += 1;
        if (line.old && line.new) changed += 1;
        else if (line.new) added += 1;
        else forgot += 1;
      }
    }
  }
  if (added) parts.push(m.rcpt_added({ count: added }));
  if (changed) parts.push(m.rcpt_changed({ count: changed }));
  if (forgot) parts.push(m.rcpt_forgot({ count: forgot }));
  for (const doc of run.documents) {
    if (doc.path === "SOUL.md") parts.push(m.rcpt_soul());
    else if (doc.path !== "MEMORY.md") parts.push(m.rcpt_topic({ name: doc.path.replace(/^memory\//, "").replace(/\.md$/, "") }));
  }
  if (shared) parts.push(m.rcpt_shared({ count: shared }));
  return parts.join(" · ");
}

export function MemoryReceipt({ run }: { run: RunMemoryChanges }) {
  const [open, setOpen] = useState(false);
  // 每份文档此刻的 revision：撤销一条之后它变了，下一条撤销用新的
  const [revisions, setRevisions] = useState<Record<string, number>>({});
  const text = summary(run);
  if (!text) return null;
  return (
    <div className="mt-3 text-label text-muted">
      <button type="button" className="cursor-pointer hover:text-text" aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <Icon name="right" className={open ? "inline-block size-3.5 rotate-90 align-[-3px] transition-transform" : "inline-block size-3.5 align-[-3px] transition-transform"} /> {text}
      </button>
      {open && (
        <ul className="m-0 mt-1.5 list-none space-y-1.5 p-0 pl-4">
          {run.documents.map((doc) =>
            doc.path === "MEMORY.md" ? (
              doc.lines.map((line, index) => (
                <LineItem
                  key={`${docKey(doc)}:${index}`}
                  doc={doc}
                  line={line}
                  revision={revisions[docKey(doc)] ?? doc.revision}
                  onRevision={(next) => setRevisions((current) => ({ ...current, [docKey(doc)]: next }))}
                />
              ))
            ) : (
              <WholeItem key={docKey(doc)} doc={doc} revision={revisions[docKey(doc)] ?? doc.revision} onRevision={(next) => setRevisions((current) => ({ ...current, [docKey(doc)]: next }))} />
            ),
          )}
        </ul>
      )}
    </div>
  );
}

function useUndo(doc: DocumentChange, onRevision: (revision: number) => void) {
  const queryClient = useQueryClient();
  const [state, setState] = useState<"idle" | "busy" | "done">("idle");
  const [fail, setFail] = useState("");
  const run = async (action: () => Promise<{ revision: number }>) => {
    setState("busy");
    setFail("");
    try {
      const view = await action();
      onRevision(view.revision);
      setState("done");
    } catch (error) {
      setFail(m.rcpt_undo_failed({ message: serverText(error) }));
      setState("idle");
    }
    void queryClient.invalidateQueries({ queryKey: keys.docs(ownerKey(ownerOf(doc))) });
  };
  return { state, fail, run };
}

function UndoButton({ state, onClick }: { state: "idle" | "busy" | "done"; onClick: () => void }) {
  if (state === "done") return <span className="text-small text-faint">{m.rcpt_undone()}</span>;
  return (
    <TextButton tone="quiet" disabled={state === "busy"} onClick={onClick}>
      {m.rcpt_undo()}
    </TextButton>
  );
}

function LineItem({ doc, line, revision, onRevision }: { doc: DocumentChange; line: MemoryLineChange; revision: number; onRevision: (revision: number) => void }) {
  const undo = useUndo(doc, onRevision);
  const shared = doc.scope === "shared";
  return (
    <li className="leading-6">
      <span className="mr-1.5">{line.old && line.new ? "~" : line.new ? "+" : "−"}</span>
      {line.new ? <FactText line={line.new} /> : <span className="line-through">{line.old}</span>}
      {line.old && line.new && <span className="ml-2 text-small text-faint line-through">{line.old}</span>}
      {shared && <span className="ml-2 text-small">{m.rcpt_shared_tag()}</span>}
      <span className="ml-3">
        <UndoButton state={undo.state} onClick={() => void undo.run(() => editMemory(ownerOf(doc), { op: "revert", remove: line.new ?? undefined, restore: line.old ?? undefined, expected: revision }))} />
      </span>
      {undo.fail && <span className="ml-2 text-negative">{undo.fail}</span>}
    </li>
  );
}

function WholeItem({ doc, revision, onRevision }: { doc: DocumentChange; revision: number; onRevision: (revision: number) => void }) {
  const undo = useUndo(doc, onRevision);
  const [show, setShow] = useState(false);
  return (
    <li className="leading-6">
      <span className="mr-1.5">~</span>
      {doc.path === "SOUL.md" ? m.rcpt_soul() : doc.path}
      <TextButton tone="quiet" className="ml-3" aria-expanded={show} onClick={() => setShow((v) => !v)}>
        {show ? m.mem_hide() : m.rcpt_compare()}
      </TextButton>
      {doc.from_revision > 0 && (
        <span className="ml-3">
          <UndoButton state={undo.state} onClick={() => void undo.run(() => restoreDocument(ownerOf(doc), doc.path, { revision: doc.from_revision, expected: revision }))} />
        </span>
      )}
      {undo.fail && <span className="ml-2 text-negative">{undo.fail}</span>}
      {show && (
        <div className="mt-1 grid gap-2 sm:grid-cols-2">
          <pre className="max-h-56 overflow-auto rounded-control bg-raised p-2 font-mono text-small leading-5 whitespace-pre-wrap text-muted shadow-ring">{doc.before || " "}</pre>
          <pre className="max-h-56 overflow-auto rounded-control bg-raised p-2 font-mono text-small leading-5 whitespace-pre-wrap text-text shadow-ring">{doc.after || " "}</pre>
        </div>
      )}
    </li>
  );
}
