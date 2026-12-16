import type { ReachClient } from './api';
import type { Visualization } from './markdown';
import { setIcon, showDialog } from './ui';

type Content = { style: string; body: string };

// Match the visualize fragment's static resource origins. The frame gets neither
// a reader URL nor a connection to the Reach API.
const resources = 'blob: data: https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://esm.sh https://fonts.bunny.net https://fonts.googleapis.com https://fonts.gstatic.com https://unpkg.com';
const components = 'https://persistent.oaistatic.com/plugins/visualize/';
const policy = [
  "default-src 'none'", "base-uri 'none'", "form-action 'none'",
  `script-src 'unsafe-inline' ${resources} ${components}`,
  `style-src 'unsafe-inline' ${resources} ${components}charts/`,
  `img-src ${resources}`, `font-src ${resources}`, `media-src ${resources}`,
  'worker-src blob:', 'connect-src blob: data:',
].join('; ');

function frameDocument({ style, body }: Content): string {
  return `<!doctype html><html lang="zh-CN" data-theme="light"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<meta name="referrer" content="no-referrer">
<meta http-equiv="Content-Security-Policy" content="${policy}">
<style>${style}
html>body { display:flow-root; margin:0; padding:0; }
.viz-carousel-previous i[data-lucide]::before { content:'‹'; }
.viz-carousel-next i[data-lucide]::before { content:'›'; }</style></head><body>
<script>
  window.openai = { widgetState: null, async setWidgetState(state) { this.widgetState = state; } };
  // A failed module import leaves the chart host empty. Retry only this frame.
  window.addEventListener('error', event => {
    if (!(event.target instanceof HTMLScriptElement) || event.target.type !== 'module') return;
    const retry = document.createElement('button');
    retry.type = 'button';
    retry.className = 'btn';
    retry.textContent = '可视化资源加载失败，点击重试';
    retry.onclick = () => location.reload();
    event.target.before(retry);
  }, true);
  new ResizeObserver(() => parent.postMessage({
    type: 'reach-visualization-height', height: Math.ceil(document.body.getBoundingClientRect().height)
  }, '*')).observe(document.body);
</script>
${body}</body></html>`;
}

const frames = new WeakMap<Window, HTMLIFrameElement>();
window.addEventListener('message', event => {
  if (event.origin !== 'null' || event.data?.type !== 'reach-visualization-height') return;
  const frame = frames.get(event.source as Window);
  const height = event.data.height;
  if (frame && Number.isFinite(height) && height > 0) frame.style.height = `${height}px`;
});

const references = new WeakMap<Element, Visualization>();

export function updateAnswer(container: HTMLElement, content: DocumentFragment, visuals: Map<string, Visualization>,
  client: ReachClient | null, root?: string): void {
  const previous = [...container.children].filter(node => references.has(node));
  const keep = new Map<Element, HTMLElement>();
  for (const [id, visual] of visuals) {
    const slot = content.getElementById(id);
    if (!slot) continue;
    const host = slot.parentNode === content ? previous.shift() : undefined;
    const old = host && references.get(host);
    if (host && old?.path === visual.path && old.title === visual.title && old.mode === visual.mode) {
      keep.set(host, slot);
    } else {
      slot.replaceWith(createVisualization(visual, client, root));
    }
  }
  // Detaching a live iframe would reset its state on each streamed text update.
  // Replace only the Markdown between unchanged top-level visualizations.
  if (!keep.size) { container.replaceChildren(content); return; }
  for (const node of [...container.childNodes]) {
    if (!(node instanceof Element && keep.has(node))) node.remove();
  }
  for (const [host, slot] of keep) {
    while (content.firstChild !== slot) host.before(content.firstChild!);
    slot.remove();
  }
  container.append(content);
}

function createVisualization(visual: Visualization, client: ReachClient | null, root?: string): HTMLElement {
  const host = document.createElement('div');
  references.set(host, visual);
  host.className = 'answer-visualization';
  host.dataset.selectionIgnore = '';
  const panel = document.createElement('dialog');
  panel.className = 'visualization';
  panel.classList.toggle('wide', visual.mode === 'wide');
  const header = document.createElement('div');
  header.className = 'dialog-header';
  const title = document.createElement('h2');
  title.textContent = visual.title?.trim() || '交互预览';
  const close = document.createElement('button');
  close.type = 'button';
  close.className = 'quiet dialog-close';
  close.addEventListener('click', () => panel.close());
  const expand = document.createElement('button');
  expand.type = 'button';
  expand.className = 'quiet';
  expand.hidden = true;
  setIcon(expand, 'expand', '放大可视化');
  expand.addEventListener('click', () => {
    // Promote the same frame to the top layer without reloading its controls.
    host.style.height = `${host.offsetHeight}px`;
    showDialog(panel);
  });
  panel.addEventListener('close', () => {
    host.style.height = '';
    expand.focus({ preventScroll: true });
  });
  header.append(close, title, expand);
  const status = document.createElement('div');
  status.className = 'visualization-status';
  status.setAttribute('role', 'status');
  status.textContent = '正在读取…';
  panel.append(header, status);
  host.append(panel);

  async function load(): Promise<void> {
    status.textContent = '正在读取…';
    try {
      if (!client) throw new Error('当前未连接电脑');
      const content = await client.request<Content>('/files/visualization', 'POST', { path: visual.path, root });
      if (!host.isConnected) return;
      const frame = document.createElement('iframe');
      frame.title = title.textContent!;
      frame.setAttribute('sandbox', 'allow-scripts');
      frame.referrerPolicy = 'no-referrer';
      frame.srcdoc = frameDocument(content);
      status.replaceWith(frame);
      frames.set(frame.contentWindow!, frame);
      expand.hidden = false;
    } catch (error) {
      const retry = document.createElement('button');
      retry.type = 'button';
      retry.className = 'quiet';
      retry.textContent = '重试';
      retry.addEventListener('click', () => void load());
      status.replaceChildren(error instanceof Error ? error.message : '可视化读取失败', retry);
    }
  }

  const observer = new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) return;
    observer.disconnect();
    void load();
  });
  observer.observe(host);
  return host;
}
