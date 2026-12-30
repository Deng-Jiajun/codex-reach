import type { ContextTarget, Mention, TurnOptions } from './types';

export function mentionLabel(target: ContextTarget): string {
  return '@' + (target.kind === 'thread' ? target.value.title : target.value.name);
}

export function mentionEnd(mention: Mention): number {
  return mention.start + mentionLabel(mention.target).length;
}

export function isMentionTrigger(text: string, end: number): boolean {
  return text[end - 1] === '@' && (end === 1 || !/[a-zA-Z0-9_.+@-]/.test(text[end - 2]));
}

// Offsets, including edits before a mention, use the textarea's UTF-16 coordinates.
// Anchor the changed range at the caret so identical adjacent labels stay distinct.
export function editedMentions(mentions: Mention[], previous: string, next: string, caret: number,
  selection?: { start: number; end: number }): Mention[] {
  if (!mentions.length || (!selection && previous === next)) return mentions;
  const delta = next.length - previous.length;
  // Replacing selected text with identical plain text must remove its binding.
  let start = selection?.start ?? 0, end = selection?.end ?? previous.length;
  if (!selection) {
    while (end > 0 && end + delta > caret && previous[end - 1] === next[end + delta - 1]) end--;
    while (start < Math.min(caret, end) && previous[start] === next[start]) start++;
  }
  return mentions.flatMap(mention => {
    if (mentionEnd(mention) <= start) return [mention];
    if (mention.start >= end) return [{ ...mention, start: mention.start + delta }];
    return [];
  });
}

// Keep ordinary attachments separate in the editor. Delivery still uses one
// native target per path/ID, even if it occurs several times in the sentence.
export function withMentions<T extends TurnOptions>(base: T, mentions: Mention[]): T & TurnOptions {
  if (!mentions.length) return base;
  const skills = [...base.skills ?? []];
  const attachments = [...base.attachments ?? []];
  const threadRefs = [...base.threadRefs ?? []];
  const mentionPositions = mentions.map(({ start, target }) => {
    const kind = target.kind;
    if (target.kind === 'thread') {
      const { id } = target.value;
      if (!threadRefs.some(entry => entry.id === id)) threadRefs.push(target.value);
      return { start, kind, id, standalone: Boolean(base.threadRefs?.some(entry => entry.id === id)) };
    }
    const id = target.value.path;
    if (target.kind === 'file') {
      if (!attachments.some(entry => entry.path === id)) attachments.push(target.value);
      return { start, kind, id, standalone: Boolean(base.attachments?.some(entry => entry.path === id)) };
    }
    if (!skills.some(entry => entry.path === id)) skills.push({ path: id, name: target.value.name });
    return { start, kind, id, standalone: Boolean(base.skills?.some(entry => entry.path === id)) };
  });
  return { ...base, skills, attachments, threadRefs, mentionPositions };
}

export function splitMentions(text: string, options: TurnOptions): { mentions: Mention[]; base: TurnOptions } {
  const { mentionPositions = [], ...base } = options;
  const mentions: Mention[] = [];
  for (const { start, kind, id, standalone } of mentionPositions) {
    let target: ContextTarget | undefined;
    if (kind === 'thread') {
      const value = options.threadRefs?.find(entry => entry.id === id);
      if (value) target = { kind, value };
    } else if (kind === 'file') {
      const value = options.attachments?.find(entry => entry.path === id);
      if (value) target = { kind, value };
    } else {
      const value = options.skills?.find(entry => entry.path === id);
      if (value) target = { kind, value };
    }
    if (!target || !text.startsWith(mentionLabel(target), start)) continue;
    mentions.push({ start, target });
    if (standalone) continue;
    if (kind === 'thread') base.threadRefs = base.threadRefs?.filter(entry => entry.id !== id);
    if (kind === 'file') base.attachments = base.attachments?.filter(entry => entry.path !== id);
    if (kind === 'skill') base.skills = base.skills?.filter(entry => entry.path !== id);
  }
  return { mentions, base };
}
