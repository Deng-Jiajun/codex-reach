import DOMPurify from 'dompurify';
import { Renderer } from 'marked';
import { answerMarkdown, markdown, type Citation, type Visualization } from './markdown';
import { updateAnswer } from './visualization';
import type { ResponseAnnotation } from './types';
import type { ReachClient } from './api';
import { loadImage, openPreview } from './files';
import { openReader } from './reader';
import { readerPath } from './reader-path';
import { setIcon } from './ui';
import { renderThreadMarkers, type ThreadNavigation } from './thread-links';

// Source offsets use rendered UTF-16 text, excluding controls injected by Reach
export function sourceText(node: Node, native = true): string {
  const copy = node.cloneNode(true) as HTMLElement;
  copy.querySelectorAll?.('[data-selection-ignore]').forEach(item => item.remove());
  if (native) copy.querySelectorAll?.<HTMLElement>('[data-source-text]').forEach(item => item.replaceWith(item.dataset.sourceText!));
  return copy.textContent ?? '';
}

export function sourceRange(container: HTMLElement, start: number, end: number, native = true): Range | null {
  const atoms: { node: Node; text: string }[] = [];
  function visit(node: Node): void {
    if (node instanceof HTMLElement && node.hasAttribute('data-selection-ignore')) return;
    if (node instanceof HTMLElement && node.dataset.sourceText !== undefined) { atoms.push({ node, text: native ? node.dataset.sourceText : node.textContent ?? '' }); return; }
    if (node instanceof Text) { atoms.push({ node, text: node.data }); return; }
    node.childNodes.forEach(visit);
  }
  visit(container);
  const range = document.createRange();
  let offset = 0;
  let started = false;
  for (const atom of atoms) {
    const limit = offset + atom.text.length;
    if (!started && start < limit) {
      if (atom.node instanceof Text) range.setStart(atom.node, Math.max(0, start - offset));
      else range.setStartBefore(atom.node);
      started = true;
    }
    if (started && end <= limit) {
      if (atom.node instanceof Text) range.setEnd(atom.node, Math.max(0, end - offset));
      else range.setEndAfter(atom.node);
      return range;
    }
    offset = limit;
  }
  return null;
}

export function rangeOffsets(content: HTMLElement, range: Range, native = true): { startOffset: number; endOffset: number } {
  const prefix = document.createRange();
  prefix.selectNodeContents(content);
  prefix.setEnd(range.startContainer, range.startOffset);
  const startOffset = sourceText(prefix.cloneContents(), native).length;
  prefix.setEnd(range.endContainer, range.endOffset);
  return { startOffset, endOffset: sourceText(prefix.cloneContents(), native).length };
}

export async function copyText(text: string, button: HTMLButtonElement): Promise<void> {
  button.disabled = true;
  const content = button.innerHTML;
  const label = button.getAttribute('aria-label') ?? button.textContent ?? '';
  try {
    if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(text);
    else {
      const input = document.createElement('textarea');
      input.value = text;
      input.className = 'attachment-copy-input';
      button.parentElement!.append(input);
      input.select();
      const copied = document.execCommand('copy');
      input.remove();
      if (!copied) throw new Error('复制失败');
    }
    setIcon(button, 'check', '已复制');
  } catch { setIcon(button, 'close', '复制失败，请重试'); }
  const status = document.createElement('span');
  status.dataset.selectionIgnore = '';
  status.className = 'sr-only'; status.setAttribute('role', 'status');
  status.textContent = button.getAttribute('aria-label');
  button.after(status);
  setTimeout(() => {
    button.innerHTML = content; button.setAttribute('aria-label', label); button.title = label;
    button.disabled = false;
    status.remove();
  }, 1600);
}

export function renderMarkdown(container: HTMLElement, body: string, annotations: ResponseAnnotation[],
  client: ReachClient | null, onAnnotation: (index: number, annotation?: ResponseAnnotation, id?: string) => void, root?: string,
  navigation?: ThreadNavigation, assistant = false): void {
  const template = document.createElement('template');
  const renderer = new Renderer();
  renderer.code = token => {
    const pre = document.createElement('pre');
    const code = document.createElement('code');
    code.textContent = token.text;
    if (token.lang) code.className = `language-${token.lang.split(/\s/)[0]}`;
    pre.append(code);
    return pre.outerHTML;
  };
  const visuals = new Map<string, Visualization>();
  const citations = new Map<string, Citation>();
  const parser = assistant && (body.includes('\uE200visualize\uE202') || body.includes(':codex-')) ? answerMarkdown(visual => {
    const id = `visual-${crypto.randomUUID()}`;
    visuals.set(id, visual);
    return `<div id="${id}"></div>`;
  }, citation => {
    const id = `cite-${crypto.randomUUID()}`;
    citations.set(id, citation);
    return `<span id="${id}"></span>`;
  }) : markdown;
  template.innerHTML = parser.parse(body, { async: false, renderer });
  // The desktop renderer concatenates block elements without HTML formatting whitespace.
  const blockSpaces = document.createTreeWalker(template.content, NodeFilter.SHOW_TEXT);
  const formatting: Text[] = [];
  while (blockSpaces.nextNode()) {
    const text = blockSpaces.currentNode as Text;
    if (/^\s+$/.test(text.data) && (text.parentNode === template.content || text.parentElement?.matches('ul,ol,li,blockquote,table,thead,tbody,tfoot,tr'))) formatting.push(text);
  }
  for (const text of formatting) text.remove();
  const imageSources: string[] = [];
  const linkTargets: string[] = [];
  for (const link of template.content.querySelectorAll('a')) {
    linkTargets.push(link.getAttribute('href') ?? '');
    link.setAttribute('href', `https://reach.invalid/link/${linkTargets.length - 1}`);
  }
  for (const picture of template.content.querySelectorAll('img')) {
    imageSources.push(picture.getAttribute('src') ?? '');
    picture.setAttribute('src', `https://reach.invalid/image/${imageSources.length - 1}`);
  }
  template.innerHTML = DOMPurify.sanitize(template.innerHTML, {
    FORBID_TAGS: ['iframe', 'form', 'button', 'input', 'style'], FORBID_ATTR: ['style', 'srcset'], ALLOW_DATA_ATTR: false,
  });
  for (const link of template.content.querySelectorAll('a')) {
    const address = linkTargets[Number(link.getAttribute('href')?.split('/').at(-1))] ?? '';
    link.href = '#';
    link.addEventListener('click', event => { event.preventDefault(); void openReader(address, client, root); });
  }
  // Remove image sources while detached so local paths never become unauthenticated requests
  for (const picture of template.content.querySelectorAll('img')) {
    const index = Number(picture.getAttribute('src')?.split('/').at(-1));
    const address = imageSources[index] ?? '';
    picture.removeAttribute('src');
    picture.referrerPolicy = 'no-referrer';
    picture.loading = 'lazy';
    picture.className = 'answer-image';
    const attachment = /^(?:https?:|data:)/i.test(address)
      ? { name: picture.alt, image: true, directory: false, url: address }
      : { name: picture.alt, image: true, directory: false, path: readerPath(address, root).path };
    const wrapper = document.createElement('span');
    wrapper.className = 'answer-image-frame';
    const retry = document.createElement('button');
    retry.type = 'button';
    retry.className = 'quiet image-retry';
    retry.dataset.selectionIgnore = '';
    retry.textContent = '正在读取图片…';
    retry.disabled = true;
    picture.replaceWith(wrapper);
    wrapper.append(picture, retry);
    // A linked image should open one viewer. Keep retry taps inside the frame too.
    wrapper.addEventListener('click', event => { event.preventDefault(); event.stopPropagation(); });
    const load = async (refresh = false) => {
      retry.hidden = false;
      retry.disabled = true;
      retry.textContent = '正在读取图片…';
      try { picture.src = await loadImage(attachment, client, refresh); }
      catch (error) {
        retry.textContent = `${picture.alt || '图片'} · ${error instanceof Error ? error.message : '读取失败'} · 重试`;
        retry.disabled = false;
      }
    };
    picture.addEventListener('load', () => { retry.hidden = true; });
    picture.addEventListener('error', () => { retry.textContent = `${picture.alt || '图片'}加载失败 · 重试`; retry.disabled = false; retry.hidden = false; });
    picture.tabIndex = 0;
    picture.setAttribute('role', 'button');
    picture.setAttribute('aria-label', `放大 ${picture.alt || '图片'}`);
    picture.addEventListener('click', () => openPreview(attachment, client));
    picture.addEventListener('keydown', event => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      event.preventDefault();
      picture.click();
    });
    retry.addEventListener('click', () => void load(true));
    void load();
  }
  for (const [slot, value] of citations) {
    const placeholder = template.content.getElementById(slot);
    if (!placeholder) continue;
    const marker = document.createElement('button');
    marker.type = 'button';
    marker.className = 'annotation-marker';
    if (value.kind === 'file') {
      const name = value.path.split(/[/\\]/).at(-1)!;
      marker.classList.add('file-citation');
      marker.textContent = [name, value.range].filter(Boolean).join(' · ');
      marker.title = [name, value.sheet, value.range].filter(Boolean).join(' · ');
      marker.dataset.sourceText = marker.textContent;
      marker.addEventListener('click', () => void openReader(value, client, root));
    } else {
      const { index, id } = value;
      const annotation = id ? annotations.find(item => item.id === id) : annotations[index];
      const nativeLabel = ['zh-CN', 'zh-Hans'].includes(client?.connection.desktopLocale ?? '') ? '注释' : 'Annotation';
      marker.dataset.sourceText = `${nativeLabel} ${index + 1}`;
      marker.disabled = !annotation && !id;
      marker.textContent = `引用 ${index + 1}${marker.disabled ? ' · 来源暂不可用' : ''}`;
      marker.addEventListener('click', () => onAnnotation(index, annotation, id));
    }
    placeholder.replaceWith(marker);
  }
  if (navigation) renderThreadMarkers(template.content, navigation);
  for (const code of template.content.querySelectorAll('pre > code.language-diff, pre > code.language-patch')) {
    const lines = (code.textContent ?? '').split('\n');
    code.replaceChildren(...lines.map((line, index) => {
      const span = document.createElement('span');
      span.className = line.startsWith('@@') || line.startsWith('diff ') || line.startsWith('--- ') || line.startsWith('+++ ')
        ? 'diff-header' : line.startsWith('+') ? 'diff-added' : line.startsWith('-') ? 'diff-removed' : 'diff-context';
      span.textContent = line + (index < lines.length - 1 ? '\n' : '');
      return span;
    }));
  }
  for (const pre of template.content.querySelectorAll('pre, blockquote')) {
    const copy = document.createElement('button');
    copy.type = 'button';
    copy.className = 'quiet copy-code';
    copy.dataset.selectionIgnore = '';
    setIcon(copy, 'copy', pre.tagName === 'PRE' ? '复制代码' : '复制引用');
    const code = sourceText(pre, false);
    copy.addEventListener('click', () => void copyText(code, copy));
    const wrapper = document.createElement('div');
    wrapper.className = 'copy-block';
    pre.replaceWith(wrapper);
    wrapper.append(pre, copy);
  }
  if (visuals.size) updateAnswer(container, template.content, visuals, client, root);
  else container.replaceChildren(template.content);
}
