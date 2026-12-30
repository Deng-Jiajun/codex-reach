import type { HistoryPage, Turn } from './types';

// A live slice can omit the opening request. Only reuse an association for
// the same answer in the same turn. An explicit empty list is authoritative.
function retainAnnotations(current: Turn[], incoming: Turn[]): Turn[] {
  let previous: Map<string, Turn> | undefined;
  return incoming.map(turn => {
    if (!turn.messages.some(message => message.kind === 'assistant' && !message.requestAnnotations
      && message.text.includes(':codex-annotation'))) return turn;
    previous ??= new Map(current.map(item => [item.id, item]));
    const known = previous.get(turn.id);
    if (!known) return turn;
    const sources = new Map(known.messages.map(message => [message.id, message.requestAnnotations]));
    const messages = turn.messages.map(message => {
      const annotations = sources.get(message.id);
      return message.kind === 'assistant' && !message.requestAnnotations && annotations
        ? { ...message, requestAnnotations: annotations } : message;
    });
    return { ...turn, messages };
  });
}

export function mergeTail(current: Turn[], incoming: Turn[], complete: boolean): Turn[] | null {
  if (current.length) incoming = retainAnnotations(current, incoming);
  if (complete || !current.length) return incoming;
  if (!incoming.length) return current;
  const boundary = current.findIndex(turn => turn.id === incoming[0].id);
  if (boundary < 0) {
    return incoming.some(turn => turn.id === current[0].id) ? incoming : null;
  }
  const previous = current[boundary].messages;
  const latest = incoming[0].messages;
  let messages = latest;
  if (previous.length && latest.length) {
    const anchor = previous.findIndex(message => message.id === latest[0].id);
    if (anchor >= 0) messages = [...previous.slice(0, anchor), ...latest];
    else if (!latest.some(message => message.id === previous[0].id)) return null;
  }
  return [...current.slice(0, boundary), { ...incoming[0], messages }, ...incoming.slice(1)];
}

export function mergeHistory(current: HistoryPage, incoming: HistoryPage): HistoryPage {
  const turns = mergeTail(current.turns, incoming.turns, !incoming.hasMore);
  const retainedOlder = turns !== null && (turns.length > incoming.turns.length
    || (turns[0]?.messages.length ?? 0) > (incoming.turns[0]?.messages.length ?? 0));
  return {
    ...incoming,
    origin: incoming.origin === undefined ? current.origin : incoming.origin,
    title: incoming.title || current.title || '未命名对话',
    turns: turns ?? incoming.turns,
    nextCursor: retainedOlder ? current.nextCursor : incoming.nextCursor,
    hasMore: retainedOlder ? current.hasMore : incoming.hasMore,
  };
}

export function prependHistory(current: HistoryPage, older: HistoryPage): HistoryPage {
  const turns = [...older.turns];
  for (const turn of current.turns) {
    const index = turns.findIndex(item => item.id === turn.id);
    if (index < 0) turns.push(turn);
    else {
      const ids = new Set(turn.messages.map(message => message.id));
      turns[index] = { ...turn, messages: [...turns[index].messages.filter(message => !ids.has(message.id)), ...turn.messages] };
    }
  }
  return { ...current, turns, hasMore: older.hasMore, nextCursor: older.nextCursor };
}
