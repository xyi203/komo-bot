// 回复正文的块级解析（渲染在 markdown.tsx）：代码块、表格、列表、标题、段落，够看就行。
// 列表按缩进嵌套：子项比父项标记多缩进 2 格及以上就算它的子内容（比 CommonMark 宽松——「1. 」下面缩 2 格的「- 」
// 照样挂在这一项下面，模型和人手写都常这么缩）。纯函数、不依赖 React，测试在 markdown-parse.test.ts。

export type ListItem = {
  /** 这一项开头的那段话（含紧跟的续行，渲染时行间 <br>）。 */
  lines: string[];
  /** 缩进在这一项下面的内容（嵌套列表、续段、代码块……），去掉公共缩进后递归解析。 */
  blocks: Block[];
};

export type Block =
  | { kind: "code"; text: string }
  | { kind: "table"; head: string[]; rows: string[][] }
  | { kind: "list"; ordered: boolean; start: number; items: ListItem[] }
  | { kind: "heading"; text: string }
  | { kind: "paragraph"; lines: string[] };

/** 列表项：缩进、标记（- * 或 1.）、正文。 */
const ITEM = /^( *)([-*]|\d+\.)\s+(.*)$/;
/** 去掉行首空白后，这些开头会另起一块（不当成上一段 / 上一项的续行）。 */
const BLOCK_START = /^(```|#{1,6}\s|([-*]|\d+\.)\s|\|)/;
/** 子内容至少要比父项标记多缩进这么多。 */
const NEST = 2;

const indentOf = (line: string) => line.length - line.trimStart().length;
const isBlank = (line: string) => !line.trim();
/** 行首空白里的 tab 当 4 格。 */
const expandTabs = (line: string) => line.replace(/^[ \t]+/, (lead) => lead.replace(/\t/g, "    "));

function dedent(lines: string[]): string[] {
  const cut = Math.min(...lines.filter((l) => !isBlank(l)).map(indentOf));
  return lines.map((l) => (isBlank(l) ? "" : l.slice(cut)));
}

/** 从 `start` 行起读一个列表（同一层、同一种：有序 / 无序），返回列表块和读到的下一行。 */
function parseList(lines: string[], start: number): [Block, number] {
  const first = ITEM.exec(lines[start]!)!;
  const base = first[1]!.length;
  const ordered = /\d/.test(first[2]!);
  const sibling = (line: string | undefined) => {
    const hit = line === undefined ? null : ITEM.exec(line);
    return !!hit && hit[1]!.length < base + NEST && /\d/.test(hit[2]!) === ordered;
  };
  const items: ListItem[] = [];
  let i = start;
  while (i < lines.length && sibling(lines[i])) {
    const head = [ITEM.exec(lines[i]!)![3]!];
    const body: string[] = [];
    let inHead = true;
    for (i++; i < lines.length; ) {
      const line = lines[i]!;
      if (isBlank(line)) {
        // 空行后面还是缩进在这一项下面的内容，就接着收（空行保留，子内容里分段要用）
        let j = i;
        while (j < lines.length && isBlank(lines[j]!)) j++;
        if (j < lines.length && indentOf(lines[j]!) >= base + NEST) {
          for (; i < j; i++) body.push("");
          inHead = false;
          continue;
        }
        break;
      }
      const nested = indentOf(line) >= base + NEST;
      if (ITEM.test(line) && !nested) break; // 同层下一项，或回到外层
      const starts = BLOCK_START.test(line.trimStart());
      if (inHead && !starts) {
        // 开头那段话的续行（缩进的，或 CommonMark 的「懒续行」）
        head.push(line.trim());
        i++;
      } else if (nested) {
        inHead = false;
        body.push(line);
        i++;
      } else break;
    }
    items.push({ lines: head, blocks: body.length ? parseMarkdown(dedent(body).join("\n")) : [] });
    // 项与项之间隔着空行仍是同一个列表（不然后面重新从 1 数）
    if (i < lines.length && isBlank(lines[i]!)) {
      let j = i;
      while (j < lines.length && isBlank(lines[j]!)) j++;
      if (!sibling(lines[j])) break;
      i = j;
    }
  }
  return [{ kind: "list", ordered, start: ordered ? Number.parseInt(first[2]!, 10) : 1, items }, i];
}

export function parseMarkdown(source: string): Block[] {
  const blocks: Block[] = [];
  const lines = source.replace(/\r/g, "").split("\n").map(expandTabs);
  const cells = (line: string) => line.trim().replace(/^\||\|$/g, "").split("|").map((c) => c.trim());
  for (let i = 0; i < lines.length; ) {
    const line = lines[i]!;
    if (line.startsWith("```")) {
      const buffer: string[] = [];
      for (i++; i < lines.length && !lines[i]!.startsWith("```"); i++) buffer.push(lines[i]!);
      i++;
      blocks.push({ kind: "code", text: buffer.join("\n") });
    } else if (/^\s*\|.*\|\s*$/.test(line) && /^\s*\|[\s:|-]+\|\s*$/.test(lines[i + 1] ?? "")) {
      const head = cells(line);
      i += 2;
      const rows: string[][] = [];
      for (; i < lines.length && /^\s*\|/.test(lines[i]!); i++) rows.push(cells(lines[i]!));
      blocks.push({ kind: "table", head, rows });
    } else if (ITEM.test(line)) {
      const [list, next] = parseList(lines, i);
      blocks.push(list);
      i = next;
    } else if (/^#{1,6}\s/.test(line)) {
      blocks.push({ kind: "heading", text: line.replace(/^#+\s/, "") });
      i++;
    } else if (isBlank(line)) {
      i++;
    } else {
      const buffer: string[] = [];
      for (; i < lines.length && !isBlank(lines[i]!) && !/^(```|#{1,6}\s|\s*([-*]|\d+\.)\s|\s*\|)/.test(lines[i]!); i++) buffer.push(lines[i]!);
      blocks.push({ kind: "paragraph", lines: buffer });
    }
  }
  return blocks;
}
