import type { LibraryItem, LibraryResponse } from "@komo/protocol";
import { useQuery } from "@tanstack/react-query";
import { get, put } from "./http";
import { keys } from "./keys";

// 资料库（docs/library.md）：bot 正式交付的文件和链接。

const path = (id: string) => `/v1/library/${encodeURIComponent(id)}`;

/** 最新一版的文件。Gateway 给它带了隔离的响应头，里面的脚本碰不到登录状态。 */
export const libraryFileUrl = (id: string, download = false) => `${path(id)}/file${download ? "?download=true" : ""}`;

export const starLibraryItem = (id: string, starred: boolean) => put<LibraryItem>(path(id), { starred });

/** 一个 bot 的；没给是全部，含已删除的 bot 留下的。 */
export function useLibrary(bot?: string) {
  return useQuery({
    queryKey: keys.libraryOf(bot),
    queryFn: () => get<LibraryResponse>("/v1/library", { bot }),
    staleTime: 0,
    refetchOnMount: "always",
    retry: false,
  });
}

/** 文件的文字内容，更新过（`version` 变了）就重取。 */
export function useLibraryText(item: LibraryItem) {
  return useQuery({
    queryKey: [...keys.library, "text", item.id, item.version],
    queryFn: async ({ signal }) => {
      const response = await fetch(libraryFileUrl(item.id), { credentials: "same-origin", signal });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      return response.text();
    },
    retry: false,
  });
}
