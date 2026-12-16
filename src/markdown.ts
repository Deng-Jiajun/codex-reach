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

// Match the whole reference before inline Markdown can change JSON escapes or links.
export function answerMarkdown(placeholder: (visual: Visualization) => string): Marked {
  return new Marked({ extensions: [chineseStrong, {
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
