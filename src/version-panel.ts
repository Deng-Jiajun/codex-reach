import { Capacitor, registerPlugin, type PluginListenerHandle } from '@capacitor/core';
import manifest from '../package.json' with { type: 'json' };
import type { ReachError } from './api';
import type { Connection } from './types';

type Download = { url: string; key: string; version: string; versionCode: number; bytes: number; sha256: string };
type Transfer = { sha256: string; received: number; state: 'downloading' | 'waiting' | 'saved' | 'opening' | 'failed'; error?: string };
const updates = registerPlugin<{
  download(options: Download): Promise<void>;
  retry(): Promise<void>;
  pause(): Promise<void>;
  install(options: { sha256: string }): Promise<void>;
  addListener(name: 'progress', callback: (event: { received: number; waiting: boolean }) => void): Promise<PluginListenerHandle>;
}>('ReachUpdates');

const panel = document.getElementById('version-panel')!;
const title = document.getElementById('version-title')!;
const description = document.getElementById('version-description')!;
const size = document.getElementById('apk-size')!;
const progress = document.getElementById('apk-progress')!;
const bar = document.getElementById('apk-bar') as HTMLProgressElement;
const bytes = document.getElementById('apk-bytes')!;
const percent = document.getElementById('apk-percent')!;
const result = document.getElementById('apk-result')!;
const button = document.getElementById('apk-button') as HTMLButtonElement;
let offer: Download | undefined;
let transfer: Transfer | undefined;

export function clearVersionPanel(): void {
  offer = undefined;
  panel.hidden = true;
}

export function pauseUpdate(): void {
  if (transfer?.state === 'downloading' || transfer?.state === 'waiting') void updates.pause();
}

export function showVersionPanel(error: ReachError, connection: Connection): void {
  const release = error.release;
  offer = undefined;
  panel.hidden = false;
  result.hidden = progress.hidden = button.hidden = true;
  size.textContent = '';
  title.textContent = '版本不匹配';
  description.textContent = error.message;
  if (release) {
    const versions = `手机 ${manifest.version} · 电脑 ${release.version}`;
    description.textContent = versions;
    if (release.apk && Capacitor.isPluginAvailable('ReachUpdates')) {
      offer = { url: connection.url, key: connection.key, version: release.version,
        versionCode: release.androidVersionCode, ...release.apk };
      renderDownload();
    } else if (release.androidVersionCode < manifest.androidVersionCode) {
      title.textContent = '请更新电脑端 Reach 服务';
    } else if (release.androidVersionCode > manifest.androidVersionCode) {
      title.textContent = '请更新手机端 Reach';
      description.textContent = `${versions}。请手动安装配套 APK。`;
    }
  }
  panel.toggleAttribute('data-download', Boolean(offer));
  panel.scrollIntoView({ block: 'nearest' });
}

const mb = (value: number) => (value / 1024 / 1024).toFixed(1);

function renderDownload(): void {
  if (!offer) return;
  const job = transfer?.sha256 === offer.sha256 ? transfer : undefined;
  const waiting = job?.state === 'waiting';
  const running = job?.state === 'downloading' || waiting;
  const opening = job?.state === 'opening';
  const saved = job?.state === 'saved' || opening;
  title.textContent = saved ? '下载完成' : waiting ? '网络恢复后自动续传' : running
    ? (job.received === offer.bytes ? '正在校验 APK' : '正在下载 APK') : '更新手机端 Reach';
  description.textContent = saved ? `Codex-Reach-${offer.version}.apk` : `${manifest.version} → ${offer.version}`;
  size.textContent = running ? '' : `${mb(offer.bytes)} MB`;
  progress.hidden = !running;
  if (running) {
    bar.max = offer.bytes;
    bar.value = job.received;
    bytes.textContent = `${mb(job.received)} / ${mb(offer.bytes)} MB`;
    percent.textContent = `${Math.floor(job.received * 100 / offer.bytes)}%`;
  }
  result.hidden = !job?.error;
  result.toggleAttribute('data-error', Boolean(job?.error));
  result.textContent = job?.error ?? '';
  button.hidden = job?.state === 'downloading';
  button.disabled = !waiting && (transfer?.state === 'downloading' || transfer?.state === 'waiting' || transfer?.state === 'opening');
  button.textContent = opening ? '正在打开安装界面…' : saved ? '安装更新' : waiting || job?.state === 'failed' ? '重新下载' : '下载 APK';
}

button.addEventListener('click', async () => {
  if (!offer || button.disabled) return;
  if (transfer?.sha256 === offer.sha256 && transfer.state === 'waiting') {
    transfer.state = 'downloading';
    renderDownload();
    await updates.retry();
    return;
  }
  if (transfer?.sha256 === offer.sha256 && transfer.state === 'saved') {
    const job = transfer;
    job.state = 'opening';
    job.error = undefined;
    renderDownload();
    try {
      await updates.install({ sha256: job.sha256 });
      job.state = 'saved';
    } catch (error) {
      job.state = (error as { code?: string })?.code === 'APK_UNAVAILABLE' ? 'failed' : 'saved';
      job.error = error instanceof Error ? error.message : '无法打开系统安装界面。';
    }
    renderDownload();
    return;
  }
  const target = offer;
  const job: Transfer = { sha256: target.sha256, received: 0, state: 'downloading' };
  transfer = job;
  renderDownload();
  let listener: PluginListenerHandle | undefined;
  try {
    listener = await updates.addListener('progress', ({ received, waiting }) => {
      job.received = received;
      job.state = waiting ? 'waiting' : 'downloading';
      renderDownload();
    });
    await updates.download(target);
    job.state = 'saved';
  } catch (error) {
    job.state = 'failed';
    job.error = error instanceof Error ? error.message : '下载失败，请检查与电脑的连接。';
  } finally {
    renderDownload();
    await listener?.remove();
  }
});
