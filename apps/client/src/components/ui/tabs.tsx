import * as Primitive from "@radix-ui/react-tabs";
import type { ComponentProps } from "react";
import { cn } from "@/lib/utils";

// shadcn/ui 的 Tabs 骨架，只带 Radix 的行为（方向键切换、tablist 语义）；外观按用处各自传 className：
// 对话 / 轨迹 / 改动是灰药丸，轨迹详情是底线标签。
const Tabs = Primitive.Root;

function TabsList({ className, ...props }: ComponentProps<typeof Primitive.List>) {
  return <Primitive.List className={cn("inline-flex", className)} {...props} />;
}

function TabsTrigger({ className, ...props }: ComponentProps<typeof Primitive.Trigger>) {
  return <Primitive.Trigger className={cn("cursor-pointer whitespace-nowrap", className)} {...props} />;
}

/** 资料页、bot 设置页的两个标签：选中的有一层灰底，没选中的只有字。 */
const pillTab = "h-9 rounded-full px-4 text-read text-muted transition-colors hover:text-text data-[state=active]:bg-active data-[state=active]:text-text narrow:h-11";

const TabsContent = Primitive.Content;

export { pillTab, Tabs, TabsContent, TabsList, TabsTrigger };
