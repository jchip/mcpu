import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { mkdtemp, rm, stat, mkdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { deleteOAuthData, getMcpuDataPath, listOAuthData, loadOAuthData, saveOAuthData } from '../src/oauth-store.ts';

describe('oauth-store', () => {
  let testDir: string;
  let originalXdg: string | undefined;

  beforeEach(async () => {
    testDir = await mkdtemp(join(tmpdir(), 'mcpu-oauth-store-'));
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

  const tokens = { access_token: 'abc', token_type: 'Bearer' };

  it('stores data under XDG_CONFIG_HOME', () => {
    expect(getMcpuDataPath()).toBe(join(testDir, 'mcpu', 'data.json'));
  });

  it('round trips saved data and sets updatedAt', async () => {
    const path = await saveOAuthData('figma', { serverUrl: 'https://a.test/mcp', tokens, scope: 'read' });
    expect(path).toBe(getMcpuDataPath());

    const loaded = await loadOAuthData('figma', 'https://a.test/mcp');
    expect(loaded).toMatchObject({ serverUrl: 'https://a.test/mcp', tokens, scope: 'read' });
    expect(Date.parse(loaded!.updatedAt)).not.toBeNaN();
  });

  it('returns undefined for an unknown server', async () => {
    await saveOAuthData('figma', { tokens });
    expect(await loadOAuthData('other')).toBeUndefined();
  });

  it('returns undefined when serverUrl differs from the stored one', async () => {
    await saveOAuthData('figma', { serverUrl: 'https://a.test/mcp', tokens });
    expect(await loadOAuthData('figma', 'https://b.test/mcp')).toBeUndefined();
  });

  it('treats a malformed data.json as empty', async () => {
    await mkdir(join(testDir, 'mcpu'), { recursive: true });
    await writeFile(getMcpuDataPath(), '{not json');

    expect(await loadOAuthData('figma')).toBeUndefined();
    await saveOAuthData('figma', { tokens });
    expect((await loadOAuthData('figma'))?.tokens).toEqual(tokens);
  });

  it('writes the data file with owner-only permissions', async () => {
    await saveOAuthData('figma', { tokens });
    const { mode } = await stat(getMcpuDataPath());
    expect(mode & 0o777).toBe(0o600);
  });

  it('keeps other servers when saving a second one', async () => {
    await saveOAuthData('first', { tokens });
    await saveOAuthData('second', { tokens: { access_token: 'xyz', token_type: 'Bearer' } });

    expect((await loadOAuthData('first'))?.tokens).toEqual(tokens);
    expect((await loadOAuthData('second'))?.tokens?.access_token).toBe('xyz');
  });

  it('lists all saved entries, empty when nothing is saved', async () => {
    expect(await listOAuthData()).toEqual({});

    await saveOAuthData('first', { serverUrl: 'https://a.test/mcp', tokens });
    await saveOAuthData('second', { tokens });

    const all = await listOAuthData();
    expect(Object.keys(all).sort()).toEqual(['first', 'second']);
    expect(all.first.serverUrl).toBe('https://a.test/mcp');
  });

  it('deletes one entry and keeps the others with owner-only permissions', async () => {
    await saveOAuthData('first', { tokens });
    await saveOAuthData('second', { tokens });

    expect(await deleteOAuthData('first')).toBe(true);
    expect(await loadOAuthData('first')).toBeUndefined();
    expect(await loadOAuthData('second')).toBeDefined();

    const { mode } = await stat(getMcpuDataPath());
    expect(mode & 0o777).toBe(0o600);
  });

  it('returns false when deleting an unknown entry', async () => {
    expect(await deleteOAuthData('missing')).toBe(false);
    await saveOAuthData('first', { tokens });
    expect(await deleteOAuthData('missing')).toBe(false);
  });
});
