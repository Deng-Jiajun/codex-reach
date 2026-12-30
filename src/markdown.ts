import { Marked, type TokenizerExtension } from 'marked';

// Accept Chinese punctuation at a strong closing boundary adjacent to Chinese text.
const chineseStrong: TokenizerExtension = {
  name: 'chineseStrong', level: 'inline',
  start(source) { return source.indexOf('**'); },
  tokenizer(source) {
    const match = /^\*\*(?=\S)((?:`[^`\n]*`|[^*`\n])+[\p{P}])\*\*(?=[\p{Script=Han}])/u.exec(source);
    if (match) return { type: 'strong', raw: match[0], text: match[1], tokens: this.lexer.inlineTokens(match[1]) };
  },
};

export const markdown = new Marked({ extensions: [chineseStrong] });

export type Visualization = { path: string; title?: string; mode?: 'wide' };
export type Citation =
  | { kind: 'annotation'; index: number; id?: string }
  | { kind: 'file'; path: string; sheet?: string; range?: string };

// Parse the original attributes before Markdown can treat a path, an underscore
// or brackets in a sheet name as formatting. Never match a partial attribute.
function citationToken(source: string): { raw: string; value: Citation } | undefined {
  const prefix = /^:codex-(annotation|file-citation)\{/.exec(source);
  if (!prefix) return;
  const attributes = new Map<string, string>();
  const attribute = /[ \t]*([a-z_]+)[ \t]*=[ \t]*"([^"\r\n]*)"/y;
  let end = prefix[0].length;
  while (end < source.length) {
    attribute.lastIndex = end;
    const match = attribute.exec(source);
    if (!match) break;
    if (attributes.has(match[1])) return;
    attributes.set(match[1], match[2]);
    end = attribute.lastIndex;
  }
  const close = /^[ \t]*\}/.exec(source.slice(end));
  if (!close) return;
  const raw = source.slice(0, end + close[0].length);
  if (prefix[1] === 'annotation') {
    const index = attributes.get('index') ?? '';
    const id = attributes.get('id');
    if (!/^[1-9]\d*$/.test(index) || !Number.isSafeInteger(Number(index)) || (id !== undefined && !id.trim())) return;
    return { raw, value: { kind: 'annotation', index: Number(index) - 1, id } };
  }
  const path = attributes.get('path');
  if (!path || !/^[a-z]:[/\\].+[^/\\]$/i.test(path)) return;
  return { raw, value: { kind: 'file', path: path.replace(/\\\\/g, '\\'), sheet: attributes.get('sheet'), range: attributes.get('range') } };
}

// Streaming text is only clipped for display. Keep the full source in history.
export function streamingAnswer(text: string): string {
  const line = text.slice(text.lastIndexOf('\n') + 1);
  const visual = line.trimStart();
  if (line.length - visual.length <= 3 && visual.startsWith('\uE200')
    && ('\uE200visualize\uE202'.startsWith(visual) || (visual.startsWith('\uE200visualize\uE202') && !visual.includes('\uE201')))) {
    return text.slice(0, -line.length);
  }
  const start = line.lastIndexOf(':codex');
  if (start < 0) return text;
  const tail = line.slice(start);
  for (const prefix of [':codex-annotation{', ':codex-file-citation{']) {
    // A closing brace inside a quoted file or sheet name is still part of the value.
    if (prefix.startsWith(tail) || (tail.startsWith(prefix) && !/^(?:[^"}]|"[^"]*")*\}/.test(tail))) return text.slice(0, -tail.length);
  }
  return text;
}

// Match the whole reference before inline Markdown can change JSON escapes or links.
export function answerMarkdown(placeholder: (visual: Visualization) => string, citation: (value: Citation) => string): Marked {
  return new Marked({ extensions: [chineseStrong, {
    name: 'citation', level: 'inline',
    start(source) { return source.indexOf(':codex-'); },
    tokenizer(source) {
      if (this.lexer.state.inLink || this.lexer.state.inRawBlock) return;
      const match = citationToken(source);
      if (match) return { type: 'citation', ...match };
    },
    renderer(token) { return citation(token.value); },
  }, {
    name: 'visualize', level: 'block',
    start(source) { return source.search(/\n {0,3}\uE200visualize\uE202/); },
    tokenizer(source, tokens) {
      if (tokens !== this.lexer.tokens) return; // Quoted and list examples are not standalone references.
      const match = /^ {0,3}\uE200visualize\uE202(\{[^\n]*\})\uE201[ \t]*(?:\n|$)/.exec(source);
      if (!match) return;
      let value: Visualization;
      try { value = JSON.parse(match[1]); } catch { return; }
      if (typeof value.path !== 'string' || !/^[a-z]:[/\\].+\.html$/i.test(value.path)
        || (value.title !== undefined && typeof value.title !== 'string')
        || (value.mode !== undefined && value.mode !== 'wide')) return;
      return { type: 'visualize', raw: match[0], value };
    },
    renderer(token) { return placeholder(token.value); },
  }] });
}
