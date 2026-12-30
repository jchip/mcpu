import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { mkdtemp, rm, stat, mkdir, writeFile, readFile, chmod, readdir } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  clearOAuthTokens, getOAuthLockPath, getOAuthMetadataPath, getOAuthRefreshLockPath, getOAuthSecretsPath, listOAuthMetadata, loadOAuthData,
  normalizeServerUrl, oauthEntryKey, saveOAuthData,
} from '../src/oauth-store.ts';

const URL_A = 'https://a.test/mcp';
const KEY_A = `figma@${URL_A}`;
const tokens = { access_token: 'abc', refresh_token: 'ref', token_type: 'Bearer', expires_in: 3600 };

const readJson = async (path: string) => JSON.parse(await readFile(path, 'utf-8'));

describe('oauth-store', () => {
  let testDir: string;
  let originalXdg: string | undefined;

  beforeEach(async () => {
    testDir = await mkdtemp(join(tmpdir(), 'mcpu-oauth-store-'));
    originalXdg = process.env.XDG_CONFIG_HOME;
    process.env.XDG_CONFIG_HOME = testDir;
  });

  afterEach(async () => {
    vi.restoreAllMocks();
    if (originalXdg !== undefined) {
      process.env.XDG_CONFIG_HOME = originalXdg;
    } else {
      delete process.env.XDG_CONFIG_HOME;
    }
    await rm(testDir, { recursive: true, force: true });
  });

  it('keeps both files under XDG_CONFIG_HOME/mcpu', () => {
    expect(getOAuthMetadataPath()).toBe(join(testDir, 'mcpu', 'oauth.json'));
    expect(getOAuthSecretsPath()).toBe(join(testDir, 'mcpu', 'oauth-secrets.json'));
  });

  it('keys entries by server name and WHATWG-normalized URL', () => {
    expect(normalizeServerUrl('HTTPS://A.test:443')).toBe('https://a.test/');
    expect(oauthEntryKey('figma', 'https://A.test')).toBe('figma@https://a.test/');
    expect(oauthEntryKey('figma', 'not a url')).toBe('figma@not a url');
  });

  it('names the refresh lock like the dashboard does', () => {
    // First 16 hex of SHA-256 of "demo@https://mcp.example.com/mcp"; pinned in the dashboard tests too.
    expect(getOAuthRefreshLockPath('demo', 'https://mcp.example.com/mcp'))
      .toBe(join(testDir, 'mcpu', 'oauth-refresh-fe2fd13e5b1990c0.lock'));
    // "demo@https://mcp.example.com/mcp work"
    expect(getOAuthRefreshLockPath('demo', 'https://mcp.example.com/mcp', 'work'))
      .toBe(join(testDir, 'mcpu', 'oauth-refresh-b3e4c22f8071f544.lock'));
  });

  it('keeps one login per account', async () => {
    await saveOAuthData('figma', { serverUrl: URL_A, tokens });
    await saveOAuthData('figma', { serverUrl: URL_A, account: 'work', tokens: { ...tokens, access_token: 'work' } });
    const meta = await listOAuthMetadata();
    expect(Object.keys(meta)).toEqual([KEY_A, `${KEY_A} work`]);
    expect(meta[KEY_A]).not.toHaveProperty('account');
    expect(meta[`${KEY_A} work`].account).toBe('work');
    expect((await loadOAuthData('figma', URL_A))?.tokens?.access_token).toBe('abc');
    expect((await loadOAuthData('figma', URL_A, 'work'))?.tokens?.access_token).toBe('work');

    await clearOAuthTokens('figma', URL_A);
    expect((await loadOAuthData('figma', URL_A))?.tokens).toBeUndefined();
    expect((await loadOAuthData('figma', URL_A, 'work'))?.tokens?.access_token).toBe('work');
  });

  it('splits secrets and metadata in the shared shape, and round trips them', async () => {
    const path = await saveOAuthData('figma', {
      serverUrl: URL_A,
      tokens: { ...tokens, issuer: 'https://auth.test/' },
      clientInformation: {
        client_id: 'client-1', client_secret: 'csecret', client_id_issued_at: 1767225600,
        token_endpoint_auth_method: 'client_secret_post', issuer: 'https://auth.test/',
      } as any,
      redirectUri: 'http://127.0.0.1:47613/callback',
      scope: 'read',
      tokensExpireAt: '2026-12-24T00:00:00.000Z',
    });
    expect(path).toBe(getOAuthSecretsPath());

    expect(await readJson(getOAuthSecretsPath())).toEqual({
      version: 1,
      entries: { [KEY_A]: { tokens, clientSecret: 'csecret' } },
    });
    const meta = await readJson(getOAuthMetadataPath());
    expect(meta.version).toBe(1);
    expect(meta.servers[KEY_A]).toEqual({
      server: 'figma',
      serverUrl: URL_A,
      issuer: 'https://auth.test/',
      clientId: 'client-1',
      clientIdIssuedAt: 1767225600,
      redirectUri: 'http://127.0.0.1:47613/callback',
      scope: 'read',
      tokenEndpointAuthMethod: 'client_secret_post',
      loggedIn: true,
      tokensExpireAt: '2026-12-24T00:00:00.000Z',
      updatedAt: expect.any(String),
    });
    expect(JSON.stringify(meta)).not.toContain('abc');
    expect(JSON.stringify(meta)).not.toContain('csecret');

    const loaded = await loadOAuthData('figma', URL_A);
    expect(loaded).toMatchObject({
      serverUrl: URL_A,
      tokens: { ...tokens, issuer: 'https://auth.test/' },
      clientInformation: {
        client_id: 'client-1', client_secret: 'csecret', client_id_issued_at: 1767225600,
        token_endpoint_auth_method: 'client_secret_post', issuer: 'https://auth.test/',
      },
      redirectUri: 'http://127.0.0.1:47613/callback',
      scope: 'read',
      tokenEndpointAuthMethod: 'client_secret_post',
      tokensExpireAt: '2026-12-24T00:00:00.000Z',
    });
  });

  it('writes both files owner-only and leaves no temp files', async () => {
    await saveOAuthData('figma', { serverUrl: URL_A, tokens });
    for (const path of [getOAuthMetadataPath(), getOAuthSecretsPath()]) {
      expect((await stat(path)).mode & 0o777).toBe(0o600);
    }
    expect((await readdir(join(testDir, 'mcpu'))).sort()).toEqual(['oauth-secrets.json', 'oauth.json']);
  });

  it('finds an entry by any spelling of its URL, and not by another URL or name', async () => {
    await saveOAuthData('figma', { serverUrl: 'https://a.test', tokens });
    expect((await loadOAuthData('figma', 'https://A.test/'))?.tokens?.access_token).toBe('abc');
    expect(await loadOAuthData('figma', 'https://b.test/mcp')).toBeUndefined();
    expect(await loadOAuthData('other', 'https://a.test')).toBeUndefined();
  });

  it('updates only its own entry in both files', async () => {
    await saveOAuthData('first', { serverUrl: URL_A, tokens });
    await saveOAuthData('second', { serverUrl: URL_A, tokens: { access_token: 'xyz', token_type: 'Bearer' } });
    await saveOAuthData('first', { serverUrl: URL_A, tokens: { access_token: 'new', token_type: 'Bearer' } });

    expect((await loadOAuthData('first', URL_A))?.tokens?.access_token).toBe('new');
    expect((await loadOAuthData('second', URL_A))?.tokens?.access_token).toBe('xyz');
    expect(Object.keys(await listOAuthMetadata()).sort()).toEqual([`first@${URL_A}`, `second@${URL_A}`]);
  });

  it('keeps entries written by others in the files', async () => {
    await mkdir(join(testDir, 'mcpu'), { recursive: true });
    const other = { tokens: { access_token: 'dash', token_type: 'Bearer' } };
    await writeFile(getOAuthSecretsPath(), JSON.stringify({ version: 1, entries: { 'x@https://x.test/': other } }), { mode: 0o600 });

    await saveOAuthData('figma', { serverUrl: URL_A, tokens });
    expect((await readJson(getOAuthSecretsPath())).entries['x@https://x.test/']).toEqual(other);
  });

  it('saving without tokens keeps existing secrets and loggedIn', async () => {
    await saveOAuthData('figma', { serverUrl: URL_A, tokens, tokensExpireAt: '2026-12-24T00:00:00.000Z' });
    await saveOAuthData('figma', { serverUrl: URL_A, clientInformation: { client_id: 'c2' } });

    const meta = (await listOAuthMetadata())[KEY_A];
    expect(meta).toMatchObject({ loggedIn: true, clientId: 'c2', tokensExpireAt: '2026-12-24T00:00:00.000Z' });
    expect((await loadOAuthData('figma', URL_A))?.tokens?.access_token).toBe('abc');
  });

  it('refuses a secrets file that group or others can read', async () => {
    await saveOAuthData('figma', { serverUrl: URL_A, tokens });
    await chmod(getOAuthSecretsPath(), 0o644);

    await expect(loadOAuthData('figma', URL_A)).rejects.toThrow(/chmod 600/);
    await expect(saveOAuthData('figma', { serverUrl: URL_A, tokens })).rejects.toThrow(/chmod 600/);
    await expect(clearOAuthTokens('figma', URL_A)).rejects.toThrow(/chmod 600/);
    await expect(stat(getOAuthLockPath())).rejects.toThrow(/ENOENT/);
  });

  it('serializes concurrent writers through oauth.lock', async () => {
    const names = Array.from({ length: 8 }, (_, i) => `s${i}`);
    await Promise.all(names.map(n => saveOAuthData(n, { serverUrl: URL_A, tokens })));
    expect(Object.keys(await listOAuthMetadata()).sort()).toEqual(names.map(n => `${n}@${URL_A}`).sort());
    expect(Object.keys((await readJson(getOAuthSecretsPath())).entries)).toHaveLength(names.length);
    await expect(stat(getOAuthLockPath())).rejects.toThrow(/ENOENT/);
  });

  it('treats malformed files as empty', async () => {
    await mkdir(join(testDir, 'mcpu'), { recursive: true });
    await writeFile(getOAuthMetadataPath(), '{not json');
    await writeFile(getOAuthSecretsPath(), '{not json', { mode: 0o600 });

    expect(await loadOAuthData('figma', URL_A)).toBeUndefined();
    await saveOAuthData('figma', { serverUrl: URL_A, tokens });
    expect((await loadOAuthData('figma', URL_A))?.tokens?.access_token).toBe('abc');
  });

  it('ignores the old data.json and leaves it untouched', async () => {
    await mkdir(join(testDir, 'mcpu'), { recursive: true });
    const dataPath = join(testDir, 'mcpu', 'data.json');
    const old = JSON.stringify({ oauth: { figma: { serverUrl: URL_A, tokens, updatedAt: 'x' } } });
    await writeFile(dataPath, old);

    expect(await loadOAuthData('figma', URL_A)).toBeUndefined();
    await saveOAuthData('other', { serverUrl: URL_A, tokens });
    expect(await readFile(dataPath, 'utf-8')).toBe(old);
  });

  describe('clearOAuthTokens', () => {
    it('deletes the secrets entry, flips loggedIn and drops tokensExpireAt', async () => {
      await saveOAuthData('figma', {
        serverUrl: URL_A, tokens, tokensExpireAt: '2026-12-24T00:00:00.000Z',
        clientInformation: { client_id: 'https://mcpu.pages.dev/oauth/client.json' },
      });
      await saveOAuthData('keep', { serverUrl: URL_A, tokens });

      expect(await clearOAuthTokens('figma', URL_A)).toBe(true);

      const secrets = await readJson(getOAuthSecretsPath());
      expect(Object.keys(secrets.entries)).toEqual([`keep@${URL_A}`]);
      const meta = (await listOAuthMetadata())[KEY_A];
      expect(meta.loggedIn).toBe(false);
      expect(meta.tokensExpireAt).toBeUndefined();
      // A public client ID stays for reuse.
      expect(meta.clientId).toBe('https://mcpu.pages.dev/oauth/client.json');
      expect((await loadOAuthData('figma', URL_A))?.tokens).toBeUndefined();
    });

    it('drops a registration whose client secret was deleted', async () => {
      await saveOAuthData('figma', {
        serverUrl: URL_A, tokens, clientInformation: { client_id: 'c1', client_secret: 's1' },
      });
      await clearOAuthTokens('figma', URL_A);
      expect((await listOAuthMetadata())[KEY_A].clientId).toBeUndefined();
    });

    it('returns false when nothing is saved', async () => {
      expect(await clearOAuthTokens('missing', URL_A)).toBe(false);
    });
  });
});
