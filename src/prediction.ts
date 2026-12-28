import type { Turn } from './types';

export type PredictionTarget = { turnId: string; messageId: string };
export type PredictionResult = PredictionTarget & { text: string | null };

export function predictionTarget(turn: Turn | undefined, status: string | null): PredictionTarget | null {
  if (!turn?.id || (status !== 'idle' && status !== 'notLoaded')) return null;
  // Item history has no turn status. The service checks the completed turn before sampling.
  if (turn.status !== 'completed' && turn.status !== 'unknown') return null;
  const answer = turn.messages.at(-1);
  if (answer?.kind !== 'assistant' || !answer.id || answer.phase !== 'final_answer'
    || !answer.text.trim() || answer.questions?.length) return null;
  return { turnId: turn.id, messageId: answer.id };
}

export function matchesAnswer(target: PredictionTarget, reply: PredictionTarget): boolean {
  return target.turnId === reply.turnId && target.messageId === reply.messageId;
}
