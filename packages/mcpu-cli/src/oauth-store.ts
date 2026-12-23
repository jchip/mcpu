import { readFile, writeFile, mkdir, chmod } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import type { OAuthClientInformationMixed, OAuthTokens } from '@modelcontextprotocol/sdk/shared/auth.js';

export interface OAuthServerData {
  serverUrl?: string;
  clientInformation?: OAuthClientInformationMixed;
  tokens?: OAuthTokens;
  redirectUri?: string;
  scope?: string;
  tokenEndpointAuthMethod?: 'client_secret_basic' | 'client_secret_post' | 'none';
  // Absolute access token expiry, fixed when the tokens were issued.
  tokensExpireAt?: string;
  updatedAt: string;
}

interface McpuDataFile {
  oauth?: Record<string, OAuthServerData>;
}

export function getMcpuConfigDir(): string {
  const configHome = process.env.XDG_CONFIG_HOME || join(homedir(), '.config');
  return join(configHome, 'mcpu');
}

export function getMcpuDataPath(): string {
  return join(getMcpuConfigDir(), 'data.json');
}

async function readDataFile(): Promise<McpuDataFile> {
  const path = getMcpuDataPath();
  if (!existsSync(path)) {
    return {};
  }

  try {
    const content = await readFile(path, 'utf-8');
    const parsed = JSON.parse(content);
    if (parsed && typeof parsed === 'object') {
      return parsed as McpuDataFile;
    }
  } catch {
    // Ignore malformed file and treat as empty
  }

  return {};
}

async function writeDataFile(data: McpuDataFile): Promise<void> {
  const dir = getMcpuConfigDir();
  if (!existsSync(dir)) {
    await mkdir(dir, { recursive: true, mode: 0o700 });
  }
  // File holds OAuth tokens, so keep it owner-only.
  const path = getMcpuDataPath();
  await writeFile(path, JSON.stringify(data, null, 2) + '\n', { encoding: 'utf-8', mode: 0o600 });
  await chmod(path, 0o600);
}

export async function loadOAuthData(serverName: string, serverUrl?: string): Promise<OAuthServerData | undefined> {
  const data = await readDataFile();
  const oauth = data.oauth?.[serverName];
  if (!oauth) {
    return undefined;
  }

  if (serverUrl && oauth.serverUrl && oauth.serverUrl !== serverUrl) {
    return undefined;
  }

  return oauth;
}

export async function saveOAuthData(serverName: string, oauthData: Omit<OAuthServerData, 'updatedAt'>): Promise<string> {
  const data = await readDataFile();
  if (!data.oauth) {
    data.oauth = {};
  }

  data.oauth[serverName] = {
    ...oauthData,
    updatedAt: new Date().toISOString(),
  };

  await writeDataFile(data);
  return getMcpuDataPath();
}

export async function listOAuthData(): Promise<Record<string, OAuthServerData>> {
  const data = await readDataFile();
  return data.oauth ?? {};
}

/** Remove a server's saved OAuth entry. Returns false when there was none. */
export async function deleteOAuthData(serverName: string): Promise<boolean> {
  const data = await readDataFile();
  if (!data.oauth?.[serverName]) {
    return false;
  }

  delete data.oauth[serverName];
  await writeDataFile(data);
  return true;
}
