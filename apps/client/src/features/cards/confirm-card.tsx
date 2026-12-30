import type { ConfirmCard as Content } from "@komo/protocol";
import { Button } from "@/components/ui/button";
import { m } from "@/paraglide/messages.js";
import { CardShell } from "./card-shell";
import { useCardAction } from "./use-card-action";

export function ConfirmCard({ id, card }: { id: string; card: Content }) {
  const { busy, fail, act } = useCardAction(id);
  return (
    <CardShell label={card.title} busy={busy} fail={fail}>
      <p className="m-0 text-read leading-6 font-semibold text-text [overflow-wrap:anywhere]">{card.title}</p>
      <pre className="mt-2.5 mb-0 max-h-44 overflow-y-auto rounded-control bg-bubble-well px-3 py-2 font-mono text-label leading-5 whitespace-pre-wrap [overflow-wrap:anywhere]">{card.detail}</pre>
      {card.place && <p className="mt-1.5 mb-0 text-small text-muted [overflow-wrap:anywhere]">{card.place}</p>}
      <div className="mt-3 flex flex-wrap gap-2">
        <Button variant="primary" className="narrow:h-11" disabled={busy} onClick={() => void act({ choice: "once" })}>
          {m.card_confirm_once()}
        </Button>
        {card.always && (
          <Button title={card.always} className="narrow:h-11" disabled={busy} onClick={() => void act({ choice: "always" })}>
            {m.card_confirm_always()}
          </Button>
        )}
        <Button className="narrow:h-11" disabled={busy} onClick={() => void act({ choice: "no" })}>
          {m.card_confirm_no()}
        </Button>
      </div>
      {card.always && <p className="mt-2 mb-0 text-small text-muted [overflow-wrap:anywhere]">{m.card_confirm_always_hint({ always: card.always })}</p>}
    </CardShell>
  );
}
