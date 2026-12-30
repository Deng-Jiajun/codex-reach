import type { ReachClient } from './api';
import type { ContextTarget, Mention } from './types';
import { openContextPicker } from './context-picker';
import { editedMentions, isMentionTrigger, mentionEnd, mentionLabel } from './mentions';
import { openReader } from './reader';
import { showDialog } from './ui';

type Context = {
  client: ReachClient;
  scope: { chatId?: string; projectId?: string };
  viewThread?: (id: string) => void;
};

// Use a paint-only layer. The real textarea owns text, composition, selection,
// scrolling and clipboard operations. A pasted @name never grants a reference.
export function bindMentions(input: HTMLTextAreaElement, context: () => Context | null) {
  const wrapper = document.createElement('span');
  wrapper.className = 'mention-input';
  const mirror = document.createElement('span');
  mirror.className = 'mention-highlights';
  mirror.ariaHidden = 'true';
  input.before(wrapper);
  wrapper.append(mirror, input);
  let previous = input.value;
  let mentions: Mention[] = [];
  let replacement: { start: number; end: number } | undefined;
  let owner = 0;
  let picker: HTMLDialogElement | undefined;

  function syncScroll(): void {
    mirror.scrollTop = input.scrollTop;
    mirror.scrollLeft = input.scrollLeft;
  }
  function paint(): void {
    mirror.replaceChildren();
    if (!mentions.length) return;
    let cursor = 0;
    for (const mention of mentions) {
      const mark = document.createElement('mark');
      mark.textContent = mentionLabel(mention.target);
      mirror.append(input.value.slice(cursor, mention.start), mark);
      cursor = mentionEnd(mention);
    }
    mirror.append(input.value.slice(cursor) + (input.value.endsWith('\n') ? '\u200b' : ''));
    syncScroll();
  }
  function set(text: string, references: Mention[] = []): void {
    owner++;
    replacement = undefined;
    input.value = previous = text;
    mentions = references.filter(ref => text.startsWith(mentionLabel(ref.target), ref.start));
    paint();
  }
  function replace(start: number, end: number, target?: ContextTarget): void {
    input.setRangeText(target ? mentionLabel(target) : '', start, end, 'end');
    mentions = editedMentions(mentions, previous, input.value, input.selectionStart);
    if (target) mentions = [...mentions, { start, target }].sort((a, b) => a.start - b.start);
    previous = input.value;
    input.dispatchEvent(new Event('input', { bubbles: true }));
  }
  function pick(): void {
    const caret = input.selectionStart;
    if (picker?.open || !isMentionTrigger(input.value, caret)) return;
    const current = context();
    if (!current) return;
    const source = input.value;
    const draft = owner;
    let position = caret;
    picker = openContextPicker(current.client, current.scope, target => {
      if (owner !== draft || input.value !== source || context()?.client !== current.client) return;
      replace(caret - 1, caret, target);
      position = input.selectionStart;
    });
    picker.addEventListener('close', () => {
      if (owner !== draft || !input.isConnected || !input.getClientRects().length || input.closest('[inert]')) return;
      input.focus({ preventScroll: true });
      input.setSelectionRange(position, position);
      syncScroll();
    }, { once: true });
  }

  input.addEventListener('scroll', syncScroll);
  input.addEventListener('input', event => {
    const edit = event as InputEvent;
    mentions = editedMentions(mentions, previous, input.value, input.selectionStart, edit.inputType ? replacement : undefined);
    replacement = undefined;
    previous = input.value;
    paint();
    if (!edit.isComposing && edit.data === '@' && (!edit.inputType || edit.inputType === 'insertText')) pick();
  }, { capture: true });
  input.addEventListener('compositionend', event => { if (event.data === '@') pick(); });
  input.addEventListener('beforeinput', event => {
    replacement = undefined;
    if (event.isComposing || !event.cancelable || !mentions.length) return;
    const start = input.selectionStart, end = input.selectionEnd;
    const backward = event.inputType === 'deleteContentBackward';
    const forward = event.inputType === 'deleteContentForward';
    if (start === end && (backward || forward)) {
      const index = backward ? start - 1 : start;
      const mention = mentions.find(item => item.start <= index && index < mentionEnd(item));
      if (!mention) return;
      event.preventDefault();
      replace(mention.start, mentionEnd(mention));
    } else if (start !== end && (event.inputType.startsWith('insert') || event.inputType.startsWith('delete'))) {
      const first = mentions.find(item => item.start < start && start < mentionEnd(item));
      const last = mentions.find(item => item.start < end && end < mentionEnd(item));
      if (first || last) input.setSelectionRange(first?.start ?? start, last ? mentionEnd(last) : end);
      replacement = { start: input.selectionStart, end: input.selectionEnd };
    }
  });
  input.addEventListener('click', event => {
    if (input.selectionStart !== input.selectionEnd) return;
    const index = [...mirror.querySelectorAll('mark')].findIndex(mark => [...mark.getClientRects()].some(rect =>
      event.clientX >= rect.left && event.clientX <= rect.right && event.clientY >= rect.top && event.clientY <= rect.bottom));
    const mention = mentions[index];
    const current = context();
    if (!mention || !current) return;
    const end = mentionEnd(mention);
    input.setSelectionRange(end, end);
    showMention(mention.target, current, () => {
      if (mentions.includes(mention)) replace(mention.start, end);
    });
  });
  return { set, get mentions() { return mentions; } };
}

function showMention(target: ContextTarget, context: Context, remove: () => void): void {
  const dialog = document.createElement('dialog');
  dialog.className = 'task-dialog mention-detail';
  dialog.innerHTML = '<div class="dialog-header"><button type="button" class="quiet">关闭</button><h2></h2></div><p class="field-note"></p><button type="button" class="quiet" data-open></button><button type="button" class="quiet" data-remove>移除此处引用</button>';
  dialog.querySelector('h2')!.textContent = mentionLabel(target);
  dialog.querySelector('p')!.textContent = target.kind === 'thread' ? target.value.id : target.value.path;
  dialog.querySelector('button')!.onclick = () => dialog.close();
  const view = dialog.querySelector<HTMLButtonElement>('[data-open]')!;
  view.textContent = target.kind === 'thread' ? '查看引用对话' : target.kind === 'skill' ? '查看 Skill' : '查看文件';
  view.hidden = target.kind === 'thread' && !context.viewThread;
  view.onclick = () => {
    dialog.close();
    if (target.kind === 'thread') context.viewThread?.(target.value.id);
    else void openReader({ path: target.value.path }, context.client);
  };
  dialog.querySelector<HTMLButtonElement>('[data-remove]')!.onclick = () => { dialog.close(); remove(); };
  dialog.onclose = () => dialog.remove();
  document.body.append(dialog);
  showDialog(dialog);
}
