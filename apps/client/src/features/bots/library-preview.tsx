import { libraryFileUrl, useLibraryText } from "@komo/api";
import type { LibraryItem } from "@komo/protocol";
import { useNavigate } from "@tanstack/react-router";
import { BlockError, SkeletonRows } from "@/components/page";
import { Markdown } from "@/components/markdown";
import { Dialog, DialogClose, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { IconButton } from "@/components/ui/icon-button";
import { errorText } from "@/lib/errors";
import { m } from "@/paraglide/messages.js";
import { formatSize } from "./library";

/** 在当前页面上看一个文件；看不了的类型只给下载。 */
export function LibraryPreview({ item, onClose }: { item: LibraryItem; onClose: () => void }) {
  const navigate = useNavigate();
  const link = "shrink-0 text-label font-medium text-muted no-underline hover:text-text";
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent
        aria-describedby={undefined}
        className="flex h-[min(860px,calc(100dvh-48px))] w-[min(960px,calc(100vw-48px))] flex-col narrow:h-[100dvh] narrow:w-screen narrow:rounded-none narrow:pt-[env(safe-area-inset-top)] narrow:pb-[env(safe-area-inset-bottom)]"
      >
        <header className="flex h-14 shrink-0 items-center gap-4 border-b border-rule pr-3 pl-5">
          <DialogTitle className="m-0 min-w-0 flex-1 truncate text-section-title font-semibold">{item.title}</DialogTitle>
          {item.file?.preview && (
            <a href={libraryFileUrl(item.id)} target="_blank" rel="noreferrer" className={link}>
              {m.library_new_tab()}
            </a>
          )}
          <a href={libraryFileUrl(item.id, true)} download={item.file?.name} className={link}>
            {m.library_download()}
          </a>
          <IconButton name="chat" label={m.library_to_chat()} onClick={() => void navigate({ to: "/sessions/$sessionId", params: { sessionId: item.session } })} />
          <DialogClose asChild>
            <IconButton name="x" label={m.library_close()} />
          </DialogClose>
        </header>
        <Body item={item} />
      </DialogContent>
    </Dialog>
  );
}

function Body({ item }: { item: LibraryItem }) {
  // 换了一版，地址也跟着变，框里才会重新打开
  const src = `${libraryFileUrl(item.id)}?v=${item.version}`;
  const frame = "min-h-0 w-full flex-1 border-0 bg-white";
  switch (item.file?.preview) {
    case "page":
      // 不给 allow-same-origin：bot 写的网页里可能有脚本，不能让它用你的登录状态
      return <iframe src={src} title={item.title} sandbox="allow-scripts allow-popups allow-popups-to-escape-sandbox" className={frame} />;
    case "pdf":
      return <iframe src={src} title={item.title} className={frame} />;
    case "image":
      return (
        <div className="flex min-h-0 flex-1 items-center justify-center bg-raised p-4">
          <img src={src} alt={item.title} className="max-h-full max-w-full object-contain" />
        </div>
      );
    case "markdown":
    case "text":
      return <Text item={item} />;
    default:
      return <p className="m-auto px-5 text-center text-label text-muted">{m.library_no_preview({ name: item.file?.name ?? "", size: formatSize(item.file?.size ?? 0) })}</p>;
  }
}

function Text({ item }: { item: LibraryItem }) {
  const text = useLibraryText(item);
  return (
    <div className="min-h-0 flex-1 overflow-auto overscroll-contain px-6 py-5 narrow:px-4">
      {text.isError ? (
        <BlockError message={m.library_error({ message: errorText(text.error) })} onRetry={() => void text.refetch()} />
      ) : text.data === undefined ? (
        <SkeletonRows count={3} />
      ) : item.file?.preview === "markdown" ? (
        <Markdown text={text.data} className="mx-auto max-w-180" />
      ) : (
        <pre className="m-0 font-mono text-label whitespace-pre-wrap [overflow-wrap:anywhere]">{text.data}</pre>
      )}
    </div>
  );
}
