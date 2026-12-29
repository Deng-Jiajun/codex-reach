import type { ModelChoice, TurnOptions } from './types';

export function switchesPersistent(selected: TurnOptions, current: TurnOptions): boolean {
  return Boolean(selected.model && selected.thinking)
    && (selected.thinking === 'persistent' || current.thinking === 'persistent')
    && (selected.model !== current.model || selected.thinking !== current.thinking);
}

export function persistentChoice(models: ModelChoice[], selected: string): ModelChoice | undefined {
  const choices = models.filter(model => model.supportedReasoningEfforts.some(e => e.reasoningEffort === 'persistent'));
  return choices.length === 1 ? choices[0] : choices.find(model => model.model === selected);
}

function showPersistentChoice(model: HTMLSelectElement, thinking: HTMLSelectElement, models: ModelChoice[]): void {
  const button = document.getElementById(`${model.id}-persistent`);
  if (!button) return;
  const choice = persistentChoice(models, model.value);
  button.hidden = !choice || thinking.value === 'persistent';
  if (!choice) return;
  button.textContent = `使用 Persistent · ${choice.displayName}`;
  button.onclick = () => {
    if (model.disabled) return;
    model.value = choice.model;
    model.dispatchEvent(new Event('change', { bubbles: true }));
    thinking.value = 'persistent';
    thinking.dispatchEvent(new Event('change', { bubbles: true }));
  };
}

export function updateThinking(
  modelSelect: HTMLSelectElement, thinkingSelect: HTMLSelectElement,
  models: ModelChoice[], requested?: string,
): void {
  thinkingSelect.replaceChildren();
  thinkingSelect.setCustomValidity('');
  const model = models.find(item => item.model === modelSelect.value);
  thinkingSelect.disabled = !model;
  if (!model) {
    thinkingSelect.add(new Option('沿用设置', ''));
    showPersistentChoice(modelSelect, thinkingSelect, models);
    return;
  }
  for (const effort of model.supportedReasoningEfforts) {
    thinkingSelect.add(new Option(effort.reasoningEffort === 'persistent' ? 'Persistent' : effort.reasoningEffort, effort.reasoningEffort));
  }
  const selected = requested ?? model.defaultReasoningEffort;
  if (!model.supportedReasoningEfforts.some(effort => effort.reasoningEffort === selected)) {
    const unavailable = new Option(`${selected}（不可用）`, selected);
    unavailable.disabled = true;
    thinkingSelect.add(unavailable);
    thinkingSelect.setCustomValidity('该模型不支持此思考深度，请重新选择');
  }
  thinkingSelect.value = selected;
  showPersistentChoice(modelSelect, thinkingSelect, models);
  thinkingSelect.onchange = () => showPersistentChoice(modelSelect, thinkingSelect, models);
}

export function populateParameters(
  modelSelect: HTMLSelectElement, thinkingSelect: HTMLSelectElement,
  models: ModelChoice[], options: TurnOptions, inheritLabel: string,
): void {
  modelSelect.replaceChildren(new Option(inheritLabel, ''));
  modelSelect.setCustomValidity('');
  for (const model of models) modelSelect.add(new Option(model.displayName, model.model));
  if (options.model && !models.some(model => model.model === options.model)) {
    const unavailable = new Option(`${options.model}（不可用）`, options.model);
    unavailable.disabled = true;
    modelSelect.add(unavailable);
    modelSelect.setCustomValidity('所选模型当前不可用，请重新选择');
  }
  modelSelect.value = options.model ?? '';
  updateThinking(modelSelect, thinkingSelect, models, options.thinking);
}

export function selectedParameters(model: HTMLSelectElement, thinking: HTMLSelectElement): TurnOptions {
  return model.value ? { model: model.value, thinking: thinking.value } : {};
}
