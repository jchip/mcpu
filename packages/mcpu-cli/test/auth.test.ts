import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { getAuthStatus, logout, toAuthStatus } from '../src/auth.ts';
import { listOAuthMetadata, loadOAuthData, saveOAuthData, type OAuthMetadataEntry } from '../src/oauth-store.ts';
import type { MCPServerConfig } from '../src/types.ts';

const mocks = vi.hoisted(() => ({
  discoverOAuthServerInfo: vi.fn(),
}));

vi.mock('@modelcontextprotocol/sdk/client/auth.js', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@modelcontextprotocol/sdk/client/auth.js')>()),
  discoverOAuthServerInfo: mocks.discoverOAuthServerInfo,
}));

const URL_A = 'https://a.test/mcp';
const tokens = {
  access_token: 'secret-access',
  refresh_token: 'secret-refresh',
  token_type: 'Bearer',
  expires_in: 3600,
};
const clientInformation = { client_id: 'client-1', client_secret: 'secret-client' };

describe('auth status', () => {
  const entry: OAuthMetadataEntry = {
    server: 'a', serverUrl: URL_A, loggedIn: true, scope: 'read',
    tokensExpireAt: '2026-01-01T01:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
  };

  it('reads status from the metadata entry', () => {
    expect(toAuthStatus('a', URL_A, entry)).toEqual({
      server: 'a',
      url: URL_A,
      loggedIn: true,
      scope: 'read',
      updatedAt: '2026-01-01T00:00:00.000Z',
      expiresAt: '2026-01-01T01:00:00.000Z',
    });
  });

  it('is logged out with no entry, or an entry marked logged out', () => {
    expect(toAuthStatus('a', URL_A)).toEqual({ server: 'a', url: URL_A, loggedIn: false });
    const out = toAuthStatus('a', URL_A, { ...entry, loggedIn: false });
    expect(out.loggedIn).toBe(false);
    expect(out.expiresAt).toBeUndefined();
  });

  describe('getAuthStatus', () => {
    let testDir: string;
    let originalXdg: string | undefined;

    beforeEach(async () => {
      testDir = await mkdtemp(join(tmpdir(), 'mcpu-auth-status-'));
      originalXdg = process.env.XDG_CONFIG_HOME;
      process.env.XDG_CONFIG_HOME = testDir;
    });

    afterEach(async () => {
      if (originalXdg !== undefined) {
        process.env.XDG_CONFIG_HOME = originalXdg;
      } else {
        delete process.env.XDG_CONFIG_HOME;
      }
      await rm(testDir, { recursive: true, force: true });
    });

    const configs = new Map<string, MCPServerConfig>([
      ['remote', { type: 'http', url: URL_A }],
      ['other', { url: 'https://b.test/mcp' }],
      ['ws', { type: 'websocket', url: 'wss://c.test' }],
      ['local', { command: 'cmd' }],
    ] as Array<[string, MCPServerConfig]>);

    it('lists only HTTP servers and never returns tokens or secrets', async () => {
      await saveOAuthData('remote', {
        serverUrl: URL_A, tokens, clientInformation, scope: 'read', tokensExpireAt: '2026-01-01T01:00:00.000Z',
      });

      const items = await getAuthStatus(configs);
      expect(items.map(i => i.server)).toEqual(['remote', 'other']);
      expect(items[0]).toMatchObject({ server: 'remote', loggedIn: true, scope: 'read' });
      expect(items[1]).toEqual({ server: 'other', url: 'https://b.test/mcp', loggedIn: false });
      expect(items[0].expiresAt).toEqual(expect.any(String));

      const json = JSON.stringify(items);
      expect(json).not.toContain('secret-');
      expect(json).not.toContain('client-1');
    });

    it('treats URLs that differ only by normalization as the same server', async () => {
      await saveOAuthData('remote', { serverUrl: 'HTTPS://A.test:443/mcp', tokens });
      const [item] = await getAuthStatus(configs, 'remote');
      expect(item.loggedIn).toBe(true);
    });

    it('filters to one server', async () => {
      const items = await getAuthStatus(configs, 'other');
      expect(items).toHaveLength(1);
      expect(items[0].server).toBe('other');
    });
  });
});

describe('logout', () => {
  let testDir: string;
  let originalXdg: string | undefined;
  let fetchMock: ReturnType<typeof vi.fn>;

  beforeEach(async () => {
    testDir = await mkdtemp(join(tmpdir(), 'mcpu-auth-logout-'));
    originalXdg = process.env.XDG_CONFIG_HOME;
    process.env.XDG_CONFIG_HOME = testDir;
    mocks.discoverOAuthServerInfo.mockReset();
    fetchMock = vi.fn().mockResolvedValue(new Response(null, { status: 200 }));
    vi.stubGlobal('fetch', fetchMock);
  });

  afterEach(async () => {
    vi.unstubAllGlobals();
    if (originalXdg !== undefined) {
      process.env.XDG_CONFIG_HOME = originalXdg;
    } else {
      delete process.env.XDG_CONFIG_HOME;
    }
    await rm(testDir, { recursive: true, force: true });
  });

  const expectLoggedOut = async () => {
    expect((await loadOAuthData('remote', URL_A))?.tokens).toBeUndefined();
    expect((await listOAuthMetadata())[`remote@${URL_A}`].loggedIn).toBe(false);
  };

  const advertise = (extra: Record<string, unknown> = {}) => {
    mocks.discoverOAuthServerInfo.mockResolvedValue({
      authorizationServerUrl: 'https://auth.test',
      authorizationServerMetadata: {
        issuer: 'https://auth.test',
        authorization_endpoint: 'https://auth.test/authorize',
        token_endpoint: 'https://auth.test/token',
        response_types_supported: ['code'],
        revocation_endpoint: 'https://auth.test/revoke',
        ...extra,
      },
    });
  };

  it('revokes refresh and access tokens when the endpoint is advertised, then deletes the entry', async () => {
    advertise({ revocation_endpoint_auth_methods_supported: ['client_secret_basic'] });
    await saveOAuthData('remote', { serverUrl: URL_A, tokens, clientInformation });

    const result = await logout('remote', URL_A);
    expect(result).toEqual({ server: 'remote', removed: true, revoked: true });
    expect(mocks.discoverOAuthServerInfo).toHaveBeenCalledWith(URL_A);
    expect(fetchMock).toHaveBeenCalledTimes(2);

    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe('https://auth.test/revoke');
    expect(init.method).toBe('POST');
    expect(init.headers.get('Authorization')).toBe(`Basic ${btoa('client-1:secret-client')}`);
    const body = init.body as URLSearchParams;
    expect(body.get('token')).toBe('secret-refresh');
    expect(body.get('token_type_hint')).toBe('refresh_token');
    expect((fetchMock.mock.calls[1][1].body as URLSearchParams).get('token')).toBe('secret-access');

    await expectLoggedOut();
  });

  it('sends client_id in the body for public clients', async () => {
    advertise();
    await saveOAuthData('remote', {
      serverUrl: URL_A,
      tokens: { access_token: 'secret-access', token_type: 'Bearer' },
      clientInformation: { client_id: 'public-1' },
    });

    await logout('remote');
    expect(fetchMock).toHaveBeenCalledTimes(1);
    const init = fetchMock.mock.calls[0][1];
    expect(init.headers.get('Authorization')).toBeNull();
    expect((init.body as URLSearchParams).get('client_id')).toBe('public-1');
  });

  it('deletes the entry even when revocation fails', async () => {
    advertise();
    fetchMock.mockRejectedValue(new Error('network down'));
    await saveOAuthData('remote', { serverUrl: URL_A, tokens, clientInformation });

    expect(await logout('remote')).toEqual({ server: 'remote', removed: true, revoked: false });
    await expectLoggedOut();
  });

  it('deletes the entry when discovery throws', async () => {
    mocks.discoverOAuthServerInfo.mockRejectedValue(new Error('HTTP 500'));
    await saveOAuthData('remote', { serverUrl: URL_A, tokens, clientInformation });

    expect(await logout('remote')).toEqual({ server: 'remote', removed: true, revoked: false });
    await expectLoggedOut();
  });

  it('skips revocation when no endpoint is advertised', async () => {
    mocks.discoverOAuthServerInfo.mockResolvedValue({
      authorizationServerUrl: 'https://auth.test',
      authorizationServerMetadata: { issuer: 'https://auth.test' },
    });
    await saveOAuthData('remote', { serverUrl: URL_A, tokens, clientInformation });

    expect(await logout('remote')).toEqual({ server: 'remote', removed: true, revoked: false });
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('with a URL, clears only that entry for the server name', async () => {
    mocks.discoverOAuthServerInfo.mockRejectedValue(new Error('offline'));
    await saveOAuthData('remote', { serverUrl: URL_A, tokens, clientInformation });
    await saveOAuthData('remote', { serverUrl: 'https://b.test/mcp', tokens });

    expect(await logout('remote', URL_A)).toMatchObject({ removed: true });
    await expectLoggedOut();
    expect((await loadOAuthData('remote', 'https://b.test/mcp'))?.tokens).toBeDefined();
  });

  it('reports nothing removed when there is no saved entry', async () => {
    expect(await logout('missing')).toEqual({ server: 'missing', removed: false, revoked: false });
    expect(mocks.discoverOAuthServerInfo).not.toHaveBeenCalled();
  });
});
