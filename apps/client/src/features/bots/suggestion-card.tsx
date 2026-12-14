import { acceptSuggestion, dismissSuggestion, keys } from "@komo/api";
import type { Suggestion } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";

/** 主动看看的一条建议（docs/lean.md §7.8）：标题、为什么、关联的 Item 或链接；采纳 = 把 ask 当用户的话发进这个 bot 的主会话，忽略 = 以后不再提类似的。 */
export function SuggestionCard({ suggestion }: { suggestion: Suggestion }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);

  const refresh = async (session?: string) => {
    const tasks: Promise<unknown>[] = [
      queryClient.invalidateQueries({ queryKey: keys.suggestions }),
      queryClient.invalidateQueries({ queryKey: keys.bots }),
      queryClient.invalidateQueries({ queryKey: keys.sessions.all }),
      queryClient.invalidateQueries({ queryKey: keys.activity }),
    ];
    if (session) {
      tasks.push(queryClient.invalidateQueries({ queryKey: keys.session(session).events }));
    }
    await Promise.all(tasks);
  };

  const accept = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const reply = await acceptSuggestion(suggestion.id);
      await refresh(reply.session);
      showToast(m.suggestions_accepted());
      void navigate({ to: "/bots/$id", params: { id: suggestion.agent } });
    } catch (error) {
      showToast(m.suggestions_error({ message: errorText(error) }));
    } finally {
      setBusy(false);
    }
  };

  const dismiss = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await dismissSuggestion(suggestion.id);
      await refresh();
    } catch (error) {
      showToast(m.suggestions_error({ message: errorText(error) }));
    } finally {
      setBusy(false);
    }
  };

  return (
    <li className="rounded-inner bg-surface px-2.5 py-2 shadow-ring">
      <p className="m-0 text-label font-medium text-text [overflow-wrap:anywhere]">{suggestion.title}</p>
      <p className="mt-1 mb-0 text-small leading-4.5 text-muted [overflow-wrap:anywhere]">{suggestion.why}</p>
      {(suggestion.link || suggestion.item) && (
        <div className="mt-1.5 flex flex-wrap gap-x-2.5 gap-y-1 text-small">
          {suggestion.item && (
            <Link to="/goals/$id" params={{ id: suggestion.item }} className="text-muted underline underline-offset-2 hover:text-text">
              {m.suggestions_item({ title: suggestion.item_title || suggestion.item })}
            </Link>
          )}
          {suggestion.link && (
            <a href={suggestion.link} target="_blank" rel="noreferrer" className="text-muted underline underline-offset-2 hover:text-text">
              {m.suggestions_link()}
            </a>
          )}
        </div>
      )}
      <div className="mt-2 flex items-center gap-1.5">
        <Button size="sm" variant="primary" disabled={busy} onClick={() => void accept()}>
          {busy ? m.suggestions_busy() : m.suggestions_accept()}
        </Button>
        <Button size="sm" variant="default" disabled={busy} onClick={() => void dismiss()}>
          {m.suggestions_dismiss()}
        </Button>
      </div>
    </li>
  );
}
