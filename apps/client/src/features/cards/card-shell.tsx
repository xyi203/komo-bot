import type { ReactNode } from "react";
import { FormError } from "@/features/items/parts";

/** 卡片的外框，和提问卡片（`ask-card.tsx`）同一个样子。 */
export function CardShell({ label, busy, fail, children }: { label: string; busy: boolean; fail: string; children: ReactNode }) {
  return (
    <section aria-label={label} aria-busy={busy} className="min-w-0 rounded-[22px] bot-bubble px-4 py-3.5">
      {children}
      {fail && (
        <div role="alert" className="mt-2">
          <FormError>{fail}</FormError>
        </div>
      )}
    </section>
  );
}
