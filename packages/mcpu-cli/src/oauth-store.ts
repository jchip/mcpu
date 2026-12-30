/**
 * OAuth store shared with the mcpu dashboard (see notes/dashboard-plan.md).
 * Secrets live in oauth-secrets.json, non-secret state in oauth.json; both owner-only.
 */
import { createHash } from 'node:crypto';
import { readFile, stat } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import type { OAuthClientInformationMixed, OAuthTokens } from '@modelcontextprotocol/sdk/shared/auth.js';
import { writeFileAtomic } from './utils/atomic-write.ts';
import { withFileLock } from './utils/file-lock.ts';

export type TokenEndpointAuthMethod = 'client_secret_basic' | 'client_secret_post' | 'none';

/** One server's OAuth state as the client flow uses it, assembled from both files. */
export interface OAuthServerData {
  serverUrl: string;
  account?: string;
  clientInformation?: OAuthClientInformationMixed;
  tokens?: OAuthTokens;
  redirectUri?: string;
  scope?: string;
  tokenEndpointAuthMethod?: TokenEndpointAuthMethod;
  // Absolute access token expiry, fixed when the tokens were issued.
  tokensExpireAt?: string;
  updatedAt: string;
}

/** Non-secret entry in oauth.json. */
export interface OAuthMetadataEntry {
  server: string;
  serverUrl: string;
  account?: string;
  issuer?: string;
  clientId?: string;
  clientIdIssuedAt?: number;
  redirectUri?: string;
  scope?: string;
  tokenEndpointAuthMethod?: TokenEndpointAuthMethod;
  loggedIn: boolean;
  tokensExpireAt?: string;
  updatedAt: string;
}

/** Entry in oauth-secrets.json. Tokens use OAuth wire names, without the SDK's issuer stamp. */
export interface OAuthSecretEntry {
  tokens: OAuthTokens;
  clientSecret?: string;
}

export function getMcpuConfigDir(): string {
  const configHome = process.env.XDG_CONFIG_HOME || join(homedir(), '.config');
  return join(configHome, 'mcpu');
}

export function getOAuthMetadataPath(): string {
  return join(getMcpuConfigDir(), 'oauth.json');
}

export function getOAuthSecretsPath(): string {
  return join(getMcpuConfigDir(), 'oauth-secrets.json');
}

/** One lock for both files, shared with the dashboard. */
export function getOAuthLockPath(): string {
  return join(getMcpuConfigDir(), 'oauth.lock');
}

export function normalizeServerUrl(url: string): string {
  try {
    return new URL(url).toString();
  } catch {
    return url;
  }
}

/**
 * Key of a login in both files: `<serverName>@<normalizedUrl>`, plus ` <account>` for a named one.
 * A normalized http URL has no spaces, so the keys can't collide.
 */
export function oauthEntryKey(server: string, serverUrl: string, account?: string): string {
  const key = `${server}@${normalizeServerUrl(serverUrl)}`;
  return account ? `${key} ${account}` : key;
}

/** One login's refresh lock, shared with the dashboard. */
export function getOAuthRefreshLockPath(server: string, serverUrl: string, account?: string): string {
  const id = createHash('sha256').update(oauthEntryKey(server, serverUrl, account)).digest('hex').slice(0, 16);
  return join(getMcpuConfigDir(), `oauth-refresh-${id}.lock`);
}

/**
 * Run `fn` while no other process can refresh, replace or clear this login.
 * May be held across network calls, unlike oauth.lock. Take it before oauth.lock, never inside.
 */
export function withOAuthRefreshLock<T>(
  server: string, serverUrl: string, account: string | undefined, fn: () => Promise<T>
): Promise<T> {
  return withFileLock(getOAuthRefreshLockPath(server, serverUrl, account), fn, { staleMs: 120_000, timeoutMs: 60_000 });
}

async function readJson(path: string, ownerOnly: boolean): Promise<Record<string, unknown> | undefined> {
  let content: string;
  try {
    if (ownerOnly && process.platform !== 'win32') {
      const { mode } = await stat(path);
      if (mode & 0o077) {
        throw new Error(`${path} is readable by other users. Run: chmod 600 ${path}`);
      }
    }
    content = await readFile(path, 'utf-8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined;
    throw error;
  }

  try {
    const parsed = JSON.parse(content);
    return parsed && typeof parsed === 'object' ? parsed : undefined;
  } catch {
    // A malformed file reads as empty.
    return undefined;
  }
}

function sectionOf<T>(file: Record<string, unknown> | undefined, name: string): Record<string, T> {
  const section = file?.[name];
  return section && typeof section === 'object' ? section as Record<string, T> : {};
}

/** All oauth.json entries by key. Never reads secrets. */
export async function listOAuthMetadata(): Promise<Record<string, OAuthMetadataEntry>> {
  return sectionOf<OAuthMetadataEntry>(await readJson(getOAuthMetadataPath(), false), 'servers');
}

async function readSecrets(): Promise<Record<string, OAuthSecretEntry>> {
  return sectionOf<OAuthSecretEntry>(await readJson(getOAuthSecretsPath(), true), 'entries');
}

async function writeMetadata(servers: Record<string, OAuthMetadataEntry>): Promise<void> {
  await writeFileAtomic(getOAuthMetadataPath(), JSON.stringify({ version: 1, servers }, null, 2) + '\n');
}

async function writeSecrets(entries: Record<string, OAuthSecretEntry>): Promise<void> {
  await writeFileAtomic(getOAuthSecretsPath(), JSON.stringify({ version: 1, entries }, null, 2) + '\n');
}

function dropUndefined<T extends object>(value: T): T {
  return Object.fromEntries(Object.entries(value).filter(([, v]) => v !== undefined)) as T;
}

export async function loadOAuthData(
  serverName: string, serverUrl: string, account?: string
): Promise<OAuthServerData | undefined> {
  const key = oauthEntryKey(serverName, serverUrl, account);
  const meta = (await listOAuthMetadata())[key];
  const secret = (await readSecrets())[key];
  if (!meta && !secret) {
    return undefined;
  }

  // The SDK binds client info and tokens to the authorization server via `issuer`.
  const issuer = meta?.issuer;
  const data: OAuthServerData = {
    serverUrl: meta?.serverUrl ?? normalizeServerUrl(serverUrl),
    updatedAt: meta?.updatedAt ?? new Date(0).toISOString(),
  };
  if (account) data.account = account;
  if (meta?.redirectUri) data.redirectUri = meta.redirectUri;
  if (meta?.scope) data.scope = meta.scope;
  if (meta?.tokenEndpointAuthMethod) data.tokenEndpointAuthMethod = meta.tokenEndpointAuthMethod;
  if (meta?.clientId) {
    data.clientInformation = dropUndefined({
      client_id: meta.clientId,
      client_secret: secret?.clientSecret,
      client_id_issued_at: meta.clientIdIssuedAt,
      token_endpoint_auth_method: meta.tokenEndpointAuthMethod,
      issuer,
    }) as OAuthClientInformationMixed;
  }
  if (secret?.tokens) {
    data.tokens = issuer ? { ...secret.tokens, issuer } : secret.tokens;
    if (meta?.tokensExpireAt) data.tokensExpireAt = meta.tokensExpireAt;
  }
  return data;
}

/** Save one server's state: secrets first, then its oauth.json entry. Returns the secrets path. */
export async function saveOAuthData(serverName: string, data: Omit<OAuthServerData, 'updatedAt'>): Promise<string> {
  return withFileLock(getOAuthLockPath(), () => saveLocked(serverName, data));
}

async function saveLocked(serverName: string, data: Omit<OAuthServerData, 'updatedAt'>): Promise<string> {
  const key = oauthEntryKey(serverName, data.serverUrl, data.account);
  const { tokens, clientInformation: client } = data;

  const entries = await readSecrets();
  if (tokens) {
    const wireTokens = { ...tokens };
    delete wireTokens.issuer;
    entries[key] = dropUndefined({ tokens: wireTokens, clientSecret: client?.client_secret });
    await writeSecrets(entries);
  }
  const loggedIn = Boolean(entries[key]?.tokens);

  const servers = await listOAuthMetadata();
  const prev = servers[key];
  const clientMethod = (client as { token_endpoint_auth_method?: TokenEndpointAuthMethod } | undefined)
    ?.token_endpoint_auth_method;
  servers[key] = dropUndefined({
    server: serverName,
    serverUrl: normalizeServerUrl(data.serverUrl),
    account: data.account,
    issuer: tokens?.issuer ?? client?.issuer ?? prev?.issuer,
    clientId: client?.client_id,
    clientIdIssuedAt: client?.client_id_issued_at,
    redirectUri: data.redirectUri,
    scope: data.scope ?? tokens?.scope,
    tokenEndpointAuthMethod: clientMethod ?? data.tokenEndpointAuthMethod,
    loggedIn,
    tokensExpireAt: tokens ? data.tokensExpireAt : (loggedIn ? prev?.tokensExpireAt : undefined),
    updatedAt: new Date().toISOString(),
  });
  await writeMetadata(servers);
  return getOAuthSecretsPath();
}

/**
 * Logout: delete the secrets entry, set loggedIn false and drop tokensExpireAt.
 * Returns false when there were no tokens to clear.
 */
export async function clearOAuthTokens(serverName: string, serverUrl: string, account?: string): Promise<boolean> {
  return withFileLock(getOAuthLockPath(), () => clearLocked(oauthEntryKey(serverName, serverUrl, account)));
}

async function clearLocked(key: string): Promise<boolean> {
  const entries = await readSecrets();
  const secret = entries[key];
  if (secret) {
    delete entries[key];
    await writeSecrets(entries);
  }

  const servers = await listOAuthMetadata();
  const meta = servers[key];
  if (meta) {
    const next: OAuthMetadataEntry = { ...meta, loggedIn: false, updatedAt: new Date().toISOString() };
    delete next.tokensExpireAt;
    // A registration can't be reused once its client secret is gone.
    if (secret?.clientSecret) {
      delete next.clientId;
      delete next.clientIdIssuedAt;
      delete next.tokenEndpointAuthMethod;
    }
    servers[key] = next;
    await writeMetadata(servers);
  }
  return Boolean(secret?.tokens || meta?.loggedIn);
}
