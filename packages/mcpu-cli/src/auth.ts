import { discoverOAuthServerInfo, selectClientAuthMethod } from '@modelcontextprotocol/sdk/client/auth.js';
import { deleteOAuthData, listOAuthData, loadOAuthData, type OAuthServerData } from './oauth-store.ts';
import { isUrlConfig, isWebSocketConfig, type MCPServerConfig } from './types.ts';

/** OAuth state of one HTTP server. Never carries tokens or client secrets. */
export interface AuthStatus {
  server: string;
  url: string;
  loggedIn: boolean;
  scope?: string;
  expiresAt?: string;
  updatedAt?: string;
}

export interface LogoutResult {
  server: string;
  removed: boolean;
  revoked: boolean;
}

function normalizeUrl(url: string): string {
  try {
    return new URL(url).toString();
  } catch {
    return url;
  }
}

export function toAuthStatus(server: string, url: string, entry?: OAuthServerData): AuthStatus {
  // Same rule as loadOAuthData: a saved entry for another URL does not count.
  const matches = entry && (!entry.serverUrl || normalizeUrl(entry.serverUrl) === normalizeUrl(url));
  const tokens = matches ? entry.tokens : undefined;
  const status: AuthStatus = { server, url, loggedIn: Boolean(tokens?.access_token) };
  if (!matches) {
    return status;
  }

  const scope = entry.scope ?? tokens?.scope;
  if (scope) status.scope = scope;
  if (entry.updatedAt) status.updatedAt = entry.updatedAt;

  if (entry.tokensExpireAt) {
    status.expiresAt = entry.tokensExpireAt;
    return status;
  }
  // Older entries: expires_in is relative to the last save, so this may run late.
  const savedAt = Date.parse(entry.updatedAt);
  if (tokens?.expires_in !== undefined && !Number.isNaN(savedAt)) {
    status.expiresAt = new Date(savedAt + tokens.expires_in * 1000).toISOString();
  }
  return status;
}

/** Auth status for every HTTP server in configs, or just `only` when given. */
export async function getAuthStatus(
  configs: Map<string, MCPServerConfig>,
  only?: string
): Promise<AuthStatus[]> {
  const saved = await listOAuthData();
  const result: AuthStatus[] = [];
  for (const [name, config] of configs) {
    if (only !== undefined && name !== only) continue;
    if (!isUrlConfig(config) || isWebSocketConfig(config)) continue;
    result.push(toAuthStatus(name, config.url, saved[name]));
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

/** Revoke tokens when possible, then always delete the saved entry. */
export async function logout(server: string): Promise<LogoutResult> {
  const entry = await loadOAuthData(server);
  if (!entry) {
    return { server, removed: false, revoked: false };
  }

  const revoked = await revokeTokens(entry);
  const removed = await deleteOAuthData(server);
  return { server, removed, revoked };
}
