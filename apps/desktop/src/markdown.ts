/**
 * The little Markdown AIs write (paragraphs, lists, headings, code blocks, **bold**,
 * *italics*, `code`, links), turned into blocks and spans that the template shows as
 * text. No HTML from the AI ever reaches the page: nothing in it can run.
 */

export type Span =
  | { kind: "text" | "bold" | "italic" | "code"; text: string }
  | { kind: "link"; text: string; href: string };

export type Block =
  | { kind: "code"; text: string; lang: string }
  | { kind: "paragraph" | "heading" | "quote"; spans: Span[] }
  | { kind: "list"; ordered: boolean; items: Span[][] };

/** Inline marks of one line or paragraph. */
export function spans(text: string): Span[] {
  const out: Span[] = [];
  // `code` first (its inside is literal), then **bold**, *italic* / _italic_, [text](url).
  const pattern = /`([^`]+)`|\*\*([^*]+)\*\*|__([^_]+)__|(?<![\w*])\*([^*\s][^*]*)\*(?![\w*])|(?<![\w])_([^_\s][^_]*)_(?![\w])|\[([^\]]+)\]\(([^)\s]+)\)/g;
  let last = 0;
  for (const m of text.matchAll(pattern)) {
    const at = m.index ?? 0;
    if (at > last) out.push({ kind: "text", text: text.slice(last, at) });
    if (m[1] !== undefined) out.push({ kind: "code", text: m[1] });
    else if (m[2] !== undefined || m[3] !== undefined) out.push({ kind: "bold", text: m[2] ?? m[3] });
    else if (m[4] !== undefined || m[5] !== undefined) out.push({ kind: "italic", text: m[4] ?? m[5] });
    else if (m[6] !== undefined) {
      // Only web links: no javascript: or file: addresses.
      if (/^https?:\/\//i.test(m[7])) out.push({ kind: "link", text: m[6], href: m[7] });
      else out.push({ kind: "text", text: m[0] });
    }
    last = at + m[0].length;
  }
  if (last < text.length) out.push({ kind: "text", text: text.slice(last) });
  return out;
}

const BULLET = /^\s*[-*•]\s+(.*)$/;
const NUMBER = /^\s*\d+[.)]\s+(.*)$/;

/** Blocks of a whole answer. */
export function blocks(text: string): Block[] {
  const out: Block[] = [];
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  let paragraph: string[] = [];
  const flush = () => {
    if (paragraph.length) out.push({ kind: "paragraph", spans: spans(paragraph.join("\n")) });
    paragraph = [];
  };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const fence = /^\s*```\s*([\w+-]*)\s*$/.exec(line);
    if (fence) {
      flush();
      const code: string[] = [];
      i++;
      while (i < lines.length && !/^\s*```\s*$/.test(lines[i])) code.push(lines[i++]);
      out.push({ kind: "code", text: code.join("\n"), lang: fence[1] });
      continue;
    }
    const heading = /^\s*#{1,6}\s+(.*)$/.exec(line);
    if (heading) {
      flush();
      out.push({ kind: "heading", spans: spans(heading[1]) });
      continue;
    }
    const quote = /^\s*>\s?(.*)$/.exec(line);
    if (quote) {
      flush();
      out.push({ kind: "quote", spans: spans(quote[1]) });
      continue;
    }
    const bullet = BULLET.exec(line);
    const number = bullet ? null : NUMBER.exec(line);
    if (bullet || number) {
      flush();
      const ordered = !!number;
      const items: Span[][] = [];
      while (i < lines.length) {
        const item = (ordered ? NUMBER : BULLET).exec(lines[i]);
        if (!item) break;
        items.push(spans(item[1]));
        i++;
      }
      i--;
      out.push({ kind: "list", ordered, items });
      continue;
    }
    if (!line.trim()) flush();
    else paragraph.push(line);
  }
  flush();
  return out;
}
