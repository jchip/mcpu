import { discoverOAuthServerInfo, selectClientAuthMethod } from '@modelcontextprotocol/sdk/client/auth.js';
import {
  clearOAuthTokens, listOAuthMetadata, loadOAuthData, oauthEntryKey, withOAuthRefreshLock,
  type OAuthMetadataEntry, type OAuthServerData,
} from './oauth-store.ts';
import { isUrlConfig, isWebSocketConfig, type MCPServerConfig } from './types.ts';
import { trustSystemCAs } from './utils/system-ca.ts';

/** OAuth state of one HTTP server. Never carries tokens or client secrets. */
export interface AuthStatus {
  server: string;
  url: string;
  account?: string;
  loggedIn: boolean;
  scope?: string;
  expiresAt?: string;
  updatedAt?: string;
  // Logged in under a URL the config no longer uses.
  stale?: boolean;
  // Logged in under an account the config, with the selected profile, does not use here.
  otherAccount?: boolean;
}

export interface LogoutResult {
  server: string;
  removed: boolean;
  revoked: boolean;
  removedUrls: string[];
  account?: string;
  // Accounts of this server that are still logged in.
  otherAccounts?: string[];
}

/** Status from an oauth.json entry; reads no secrets. */
export function toAuthStatus(server: string, url: string, entry?: OAuthMetadataEntry, account = entry?.account): AuthStatus {
  const status: AuthStatus = { server, url, loggedIn: Boolean(entry?.loggedIn) };
  if (account) status.account = account;
  if (!entry) {
    return status;
  }
  if (entry.scope) status.scope = entry.scope;
  if (entry.updatedAt) status.updatedAt = entry.updatedAt;
  if (entry.loggedIn && entry.tokensExpireAt) status.expiresAt = entry.tokensExpireAt;
  return status;
}

/**
 * Auth status for every HTTP server in configs, or just `only` when given.
 * Each server's row is followed by its other logged-in entries: other accounts, or marked stale under another URL.
 */
export async function getAuthStatus(
  configs: Map<string, MCPServerConfig>,
  only?: string
): Promise<AuthStatus[]> {
  const saved = await listOAuthMetadata();
  const result: AuthStatus[] = [];
  for (const [name, config] of configs) {
    if (only !== undefined && name !== only) continue;
    if (!isUrlConfig(config) || isWebSocketConfig(config)) continue;
    const { account } = config;
    const key = oauthEntryKey(name, config.url, account);
    result.push(toAuthStatus(name, config.url, saved[key], account));
    for (const [otherKey, entry] of Object.entries(saved)) {
      if (otherKey !== key && entry.server === name && entry.loggedIn) {
        const why = entry.account === account ? { stale: true } : { otherAccount: true };
        result.push({ ...toAuthStatus(name, entry.serverUrl, entry), ...why });
      }
    }
  }
  return result;
}

/** Find the authorization server's revocation endpoint via RFC 9728 / RFC 8414 discovery. */
async function findRevocationEndpoint(serverUrl: string): Promise<{
  endpoint: string;
  authMethods: string[];
} | undefined> {
  const { authorizationServerMetadata } = await discoverOAuthServerInfo(serverUrl);
  // RFC 8414 metadata keeps revocation fields; the SDK strips them from OIDC discovery results.
  const metadata = authorizationServerMetadata as {
    revocation_endpoint?: string;
    revocation_endpoint_auth_methods_supported?: string[];
    token_endpoint_auth_methods_supported?: string[];
  } | undefined;
  if (!metadata?.revocation_endpoint) {
    return undefined;
  }
  const authMethods = metadata.revocation_endpoint_auth_methods_supported
    ?? metadata.token_endpoint_auth_methods_supported ?? [];
  return { endpoint: metadata.revocation_endpoint, authMethods };
}

/**
 * Best-effort RFC 7009 revocation of the saved tokens.
 * Returns true when the server accepted at least one revocation.
 */
export async function revokeTokens(entry: OAuthServerData): Promise<boolean> {
  const { tokens, clientInformation, serverUrl } = entry;
  if (!tokens || !clientInformation || !serverUrl) {
    return false;
  }

  trustSystemCAs();
  try {
    const found = await findRevocationEndpoint(serverUrl);
    if (!found) {
      return false;
    }

    const method = selectClientAuthMethod(clientInformation, found.authMethods);
    const toRevoke: Array<[string, string]> = [];
    if (tokens.refresh_token) toRevoke.push([tokens.refresh_token, 'refresh_token']);
    if (tokens.access_token) toRevoke.push([tokens.access_token, 'access_token']);

    let revoked = false;
    for (const [token, hint] of toRevoke) {
      const headers = new Headers({ 'Content-Type': 'application/x-www-form-urlencoded' });
      const body = new URLSearchParams({ token, token_type_hint: hint });
      const { client_id, client_secret } = clientInformation;
      if (method === 'client_secret_basic' && client_secret) {
        headers.set('Authorization', `Basic ${btoa(`${client_id}:${client_secret}`)}`);
      } else {
        body.set('client_id', client_id);
        if (method === 'client_secret_post' && client_secret) {
          body.set('client_secret', client_secret);
        }
      }

      try {
        const res = await fetch(found.endpoint, { method: 'POST', headers, body });
        if (res.ok) revoked = true;
      } catch {
        // Ignore; the local entry is deleted regardless.
      }
    }
    return revoked;
  } catch {
    return false;
  }
}

/**
 * Revoke tokens when possible, then always clear them from the store.
 * Clears every saved entry for the server and account, whatever its URL, since the configured URL may have changed.
 */
export async function logout(server: string, account?: string): Promise<LogoutResult> {
  const entries = Object.values(await listOAuthMetadata()).filter(e => e.server === server);
  const urls = entries.filter(e => e.account === account).map(e => e.serverUrl);

  let revoked = false;
  const removedUrls: string[] = [];
  for (const serverUrl of urls) {
    // Locked so a refresh in progress can't save the login back.
    await withOAuthRefreshLock(server, serverUrl, account, async () => {
      const entry = await loadOAuthData(server, serverUrl, account);
      if (!entry) return;
      if (await revokeTokens(entry)) revoked = true;
      if (await clearOAuthTokens(server, serverUrl, account)) removedUrls.push(serverUrl);
    });
  }
  const result: LogoutResult = { server, removed: removedUrls.length > 0, revoked, removedUrls };
  if (account) result.account = account;
  const others = new Set(entries.filter(e => e.account !== account && e.loggedIn).map(e => e.account ?? 'default'));
  if (others.size > 0) result.otherAccounts = [...others];
  return result;
}
