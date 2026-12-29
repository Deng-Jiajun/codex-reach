import type { LiveView, TurnOptions } from './types';

export type SendMode = 'immediate' | 'queue';

export function planSend(view: Pick<LiveView, 'status' | 'activeTurnId' | 'control' | 'waiting'>,
  options: TurnOptions, mode: SendMode) {
  const active = view.status === 'active';
  let queueOnly = '';
  if (active) {
    if (!view.activeTurnId || options.expectedPermission) queueOnly = '暂时只能排队到下一轮';
    else if (!view.control && view.waiting) queueOnly = '请在电脑端处理待办请求';
    else if (!view.control && (options.skills?.length || options.attachments?.some(file => file.image))) {
      queueOnly = '图片和 Skill 只能排队到下一轮';
    }
  }
  const queued = active && (mode === 'queue' || Boolean(queueOnly));
  return {
    queued, queueOnly, canChoose: active && !queueOnly,
    steerTurnId: active && !queued ? view.activeTurnId : null,
  };
}
