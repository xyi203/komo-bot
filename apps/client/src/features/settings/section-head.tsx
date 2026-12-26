import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

/** 设置每一节的大标题：右上角给浮着的关闭按钮让位。`right` 放这一节的主控件，排在标题下面一行。 */
export function SectionHead({ title, description, right }: { title: string; description?: ReactNode; right?: ReactNode }) {
  return (
    <div className={cn("mb-7 px-5 pt-8 max-[600px]:px-4 max-[600px]:pt-2", description || right ? "max-[600px]:mb-5" : "max-[600px]:mb-0")}>
      <h3 className="m-0 pr-10 text-page-title font-semibold max-[600px]:hidden">{title}</h3>
      {description && <p className="mt-1.5 mb-0 text-label leading-5 text-muted">{description}</p>}
      {right && <div className="mt-4">{right}</div>}
    </div>
  );
}
