import { cn } from "@/lib/utils";

/** komo 的标志（三个橙色圆）：侧栏左上角与登录页共用。 */
export function Logo({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 28 28" aria-hidden="true" className={cn("shrink-0", className)}>
      <circle cx="11" cy="12" r="8" className="fill-accent" />
      <circle cx="20.5" cy="18.5" r="4.5" className="fill-accent" fillOpacity="0.55" />
      <circle cx="20" cy="7" r="2.5" className="fill-accent" fillOpacity="0.3" />
    </svg>
  );
}
