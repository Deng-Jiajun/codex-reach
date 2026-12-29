import { CapacitorHttp } from '@capacitor/core';
import manifest from '../package.json' with { type: 'json' };
import type { Connection, ModelChoice } from './types';

const reachVersion = manifest.version;

export type ServerRelease = {
  version: string;
  androidVersionCode: number;
  apk?: { bytes: number; sha256: string };
};

function serverRelease(data: ServerRelease | null): ServerRelease | undefined {
  if (!data || typeof data.version !== 'string' || !/^\d+\.\d+\.\d+(?:-preview)?$/.test(data.version)
    || !Number.isSafeInteger(data.androidVersionCode) || data.androidVersionCode <= 0) return;
  const { version, androidVersionCode, apk } = data;
  const newer = androidVersionCode > manifest.androidVersionCode && version !== reachVersion;
  if (newer && apk && Number.isSafeInteger(apk.bytes) && apk.bytes > 0
    && typeof apk.sha256 === 'string' && /^[a-f0-9]{64}$/.test(apk.sha256)) {
    return { version, androidVersionCode, apk: { bytes: apk.bytes, sha256: apk.sha256 } };
  }
  return { version, androidVersionCode };
}

export class ReachError extends Error {
  readonly status: number;
  readonly release?: ServerRelease;
  constructor(message: string, status: number, release?: ServerRelease) {
    super(message);
    this.status = status;
    this.release = release;
  }
}

type ServerStatus = Pick<Connection, 'serverId' | 'desktopLocale'> & {
  version: string; desktopVersion: string | null; cliVersion: string | null;
  controlConnected: boolean; monitorHealthy: boolean;
};

export class ReachClient {
  private versionChecked = false;
  private statusRequest?: Promise<ServerStatus>;
  private models: ModelChoice[] = [];
  private modelsRequest?: Promise<ModelChoice[]>;

  readonly connection: Connection;
  constructor(connection: Connection) { this.connection = connection; }

  cachedModels(): ModelChoice[] {
    return this.models;
  }

  loadModels(): Promise<ModelChoice[]> {
    if (!this.modelsRequest) {
      this.modelsRequest = this.request<{ models: ModelChoice[] }>('/models').then(result => {
        this.models = result.models;
        return this.models;
      }).finally(() => { this.modelsRequest = undefined; });
    }
    return this.modelsRequest;
  }

  getStatus(): Promise<ServerStatus> {
    if (!this.statusRequest) {
      this.statusRequest = this.fetch<ServerStatus>('/status', 'GET').then(status => {
        if (status?.version !== reachVersion) {
          throw new ReachError(`手机 Reach 版本为 ${reachVersion}，电脑版本为 ${status?.version || '未知'}。请同步更新手机 APK 和电脑服务。`, 412);
        }
        this.versionChecked = true;
        return status;
      }).catch(error => {
        this.versionChecked = false;
        if (error instanceof ReachError && error.status === 404) {
          throw new ReachError(`电脑未提供 Reach ${reachVersion} 接口，请同步更新手机 APK 和电脑服务。`, 412);
        }
        throw error;
      }).finally(() => { this.statusRequest = undefined; });
    }
    return this.statusRequest;
  }

  async request<T>(path: string, method = 'GET', data?: unknown): Promise<T> {
    if (!this.versionChecked || this.statusRequest) await this.getStatus();
    return this.fetch<T>(path, method, data);
  }

  private async fetch<T>(path: string, method: string, data?: unknown): Promise<T> {
    const response = await CapacitorHttp.request({
      url: `${this.connection.url}/api/${reachVersion}${path}`, method,
      headers: { Authorization: `Bearer ${this.connection.key}`, 'Content-Type': 'application/json' },
      data, responseType: 'json', connectTimeout: 8000, readTimeout: 25000,
      disableRedirects: true, webFetchExtra: { redirect: 'error' },
    });
    if (response.status < 200 || response.status >= 300) {
      if (response.status === 412) this.versionChecked = false;
      const release = response.status === 412 ? serverRelease(response.data) : undefined;
      throw new ReachError(response.data?.error ?? `请求失败，HTTP ${response.status}`, response.status, release);
    }
    return response.data as T;
  }
}
