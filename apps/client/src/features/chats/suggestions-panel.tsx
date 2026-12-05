import { acceptSuggestion, dismissSuggestion, keys, useSuggestions } from "@komo/api";
import type { Suggestion } from "@komo/protocol";
import { useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { Icon } from "@/components/icon";
import { Button } from "@/components/ui/button";
import { errorText } from "@/lib/errors";
import { showToast } from "@/lib/toast";
import { m } from "@/paraglide/messages.js";

export function SuggestionsPanel() {
  const query = useSuggestions();
  const suggestions = query.data?.suggestions ?? [];
  if (suggestions.length === 0) return null;

  return (
    <section aria-label={m.suggestions_title()} className="mt-3 border-t border-border pt-2.5">
      <div className="mx-2.5 mb-1.5 flex items-center justify-between text-small text-faint">
        <span className="flex items-center gap-1.5 font-medium">
          <Icon name="eye" className="size-3.5" />
          {m.suggestions_title()}
        </span>
        <span className="tabular-nums">{suggestions.length}</span>
      </div>
      <ul className="flex flex-col gap-1.5 px-1">
        {suggestions.map((suggestion) => (
          <SuggestionCard key={suggestion.id} suggestion={suggestion} />
        ))}
      </ul>
    </section>
  );
}

function SuggestionCard({ suggestion }: { suggestion: Suggestion }) {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);

  const refresh = async (session?: string) => {
    const tasks: Promise<unknown>[] = [
      queryClient.invalidateQueries({ queryKey: keys.suggestions }),
      queryClient.invalidateQueries({ queryKey: keys.chats }),
      queryClient.invalidateQueries({ queryKey: keys.sessions.all }),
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
      void navigate({ to: "/" });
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
