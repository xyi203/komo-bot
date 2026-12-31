import { Icon } from "@/components/icon";

/** 卡片处理完记下的一行：不是谁说的话，不画气泡。 */
export function ReceiptLine({ text, declined = false }: { text: string; declined?: boolean }) {
  return (
    <p className="mt-3 mb-0 flex items-center gap-1.5 text-small text-muted">
      <Icon name={declined ? "x" : "check"} className="size-3.5 shrink-0" />
      <span title={text} className="min-w-0 truncate">
        {text}
      </span>
    </p>
  );
}
