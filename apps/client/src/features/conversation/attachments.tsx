import { Icon } from "@/components/icon";
import { ImageZoom } from "@/components/image-zoom";
import { cn } from "@/lib/utils";
import { m } from "@/paraglide/messages.js";

/**
 * 附件在消息里只是正文开头的几行说明（Gateway 不认识附件，docs/web.md §5）：网页输入框的附件写成这个样子
 * （聊天渠道删除之前收进来的图片在旧会话里也是这个写法，仍要认得出来）。形状与
 * `crates/komo-gateway/src/inbox.rs` 的 `image_note` / `file_note` 逐字对应，改了要一起改。
 */
const IMAGE_NOTE = /^\[用户发来一张图片，已存到 (.+)，用 read 查看\]$/;
const FILE_NOTE = /^\[用户发来一个文件 (.+?)，已存到 (.+)，用 read 查看\]$/;
/** 收件箱里按内容哈希命名的图片才取得回来（`GET /v1/attachments/{收件箱}/{文件名}`）。 */
const INBOX_IMAGE = /[/\\]inbox[/\\]([a-z0-9_-]{1,32})[/\\]([0-9a-f]{16}\.(?:png|jpg|gif|webp))$/;

export type Attachment = { kind: "image"; path: string; url?: string } | { kind: "file"; path: string; name: string };

/** 把正文开头的附件说明拆出来；剩下的是用户自己写的话。 */
export function splitAttachments(text: string): { attachments: Attachment[]; text: string } {
  const lines = text.split("\n");
  const attachments: Attachment[] = [];
  let at = 0;
  for (; at < lines.length; at++) {
    const image = IMAGE_NOTE.exec(lines[at]);
    if (image) {
      const hit = INBOX_IMAGE.exec(image[1]);
      attachments.push({ kind: "image", path: image[1], url: hit ? `/v1/attachments/${hit[1]}/${hit[2]}` : undefined });
      continue;
    }
    const file = FILE_NOTE.exec(lines[at]);
    if (file) {
      attachments.push({ kind: "file", name: file[1], path: file[2] });
      continue;
    }
    break;
  }
  return { attachments, text: lines.slice(at).join("\n") };
}

/**
 * 用户消息里的附件：图片在上、文件标签在下，悬停看完整路径。只有一张图时按原比例放大（宽高都不过 320）；
 * 多张时是一样大的方块（两张 160，三张起 120），靠右换行，图还没到时先占着灰底，不跳版。
 * 取不回来的图退成文件名标签；点图看大图。
 */
export function AttachmentList({ attachments }: { attachments: readonly Attachment[] }) {
  if (!attachments.length) return null;
  const images = attachments.filter((a): a is Attachment & { kind: "image"; url: string } => a.kind === "image" && !!a.url);
  const others = attachments.filter((a) => !(a.kind === "image" && a.url));
  const single = images.length === 1;
  return (
    <div className="flex max-w-[80%] flex-col items-end gap-1.5 max-[600px]:max-w-[88%]">
      {images.length > 0 && (
        <div className="flex flex-wrap justify-end gap-1">
          {images.map((a, i) => (
            <ImageZoom key={i} src={a.url} name={baseName(a.path)} title={a.path} className={single ? "rounded-[16px]" : "rounded-[12px]"}>
              <img
                src={a.url}
                alt={m.attachment_image()}
                loading="lazy"
                className={cn(
                  "bg-raised shadow-ring transition-[filter] hover:brightness-95",
                  single ? "max-h-80 max-w-[min(320px,70vw)] rounded-[16px] object-contain" : "rounded-[12px] object-cover",
                  !single && (images.length === 2 ? "size-40" : "size-30 max-[600px]:size-24"),
                )}
              />
            </ImageZoom>
          ))}
        </div>
      )}
      {others.length > 0 && (
        <div className="flex flex-wrap justify-end gap-1.5">
          {others.map((a, i) => (
            <span key={i} title={a.path} className="inline-flex h-8 max-w-60 items-center gap-1.5 rounded-control bg-raised px-2.5 text-label text-text">
              <Icon name="file" className="size-3.5 shrink-0 text-muted" />
              <span className="truncate">{a.kind === "file" ? a.name : baseName(a.path)}</span>
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

function baseName(path: string): string {
  return path.split(/[/\\]/).pop() || path;
}
