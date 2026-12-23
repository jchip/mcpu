import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { mkdtemp, rm, readFile, writeFile, stat, utimes } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { acquireFileLock, withFileLock } from '../../src/utils/file-lock.ts';

/** A pid that is not running: a child that already exited. */
function deadPid(): number {
  const child = spawnSync(process.execPath, ['-e', 'console.log(process.pid)'], { encoding: 'utf-8' });
  return Number(child.stdout.trim());
}

describe('file-lock', () => {
  let dir: string;
  let lockPath: string;

  beforeEach(async () => {
    dir = await mkdtemp(join(tmpdir(), 'mcpu-file-lock-'));
    lockPath = join(dir, 'mcpu', 'oauth.lock');
  });

  afterEach(async () => {
    await rm(dir, { recursive: true, force: true });
  });

  it('creates an owner-only lock with pid and ts, and release removes it', async () => {
    const before = Date.now();
    const release = await acquireFileLock(lockPath);
    const lock = JSON.parse(await readFile(lockPath, 'utf-8'));
    expect(lock.pid).toBe(process.pid);
    expect(lock.ts).toBeGreaterThanOrEqual(before);
    if (process.platform !== 'win32') {
      expect((await stat(lockPath)).mode & 0o777).toBe(0o600);
    }
    await release();
    expect(existsSync(lockPath)).toBe(false);
  });

  it('a second acquirer waits, then gets the lock after release', async () => {
    const release = await acquireFileLock(lockPath);
    let second = false;
    const waiting = acquireFileLock(lockPath).then((r) => { second = true; return r; });
    await new Promise(resolve => setTimeout(resolve, 100));
    expect(second).toBe(false);
    await release();
    const release2 = await waiting;
    expect(second).toBe(true);
    await release2();
    expect(existsSync(lockPath)).toBe(false);
  });

  it('times out with an error naming the lock file', async () => {
    const release = await acquireFileLock(lockPath);
    const start = Date.now();
    await expect(acquireFileLock(lockPath, { timeoutMs: 200 })).rejects.toThrow(lockPath);
    expect(Date.now() - start).toBeGreaterThanOrEqual(200);
    await release();
  });

  it('takes over a lock whose pid is dead', async () => {
    await acquireFileLock(lockPath);
    await writeFile(lockPath, JSON.stringify({ pid: deadPid(), ts: Date.now() }));
    const release = await acquireFileLock(lockPath, { timeoutMs: 200 });
    expect(JSON.parse(await readFile(lockPath, 'utf-8')).pid).toBe(process.pid);
    await release();
  });

  it('takes over a lock older than 30 s even when its pid is alive', async () => {
    await acquireFileLock(lockPath);
    await writeFile(lockPath, JSON.stringify({ pid: process.pid, ts: Date.now() - 31_000 }));
    const release = await acquireFileLock(lockPath, { timeoutMs: 200 });
    expect(JSON.parse(await readFile(lockPath, 'utf-8')).ts).toBeGreaterThan(Date.now() - 5_000);
    await release();
  });

  it('judges unreadable lock content by its mtime', async () => {
    await acquireFileLock(lockPath);
    await writeFile(lockPath, '');
    await expect(acquireFileLock(lockPath, { timeoutMs: 100 })).rejects.toThrow(lockPath);
    const old = new Date(Date.now() - 31_000);
    await utimes(lockPath, old, old);
    const release = await acquireFileLock(lockPath, { timeoutMs: 200 });
    await release();
  });

  it('release leaves a lock that is no longer ours', async () => {
    const release = await acquireFileLock(lockPath);
    const other = JSON.stringify({ pid: process.pid, ts: 1 });
    await writeFile(lockPath, other);
    await release();
    expect(await readFile(lockPath, 'utf-8')).toBe(other);
  });

  it('releases the lock when the locked work throws', async () => {
    await expect(withFileLock(lockPath, async () => { throw new Error('boom'); })).rejects.toThrow('boom');
    expect(existsSync(lockPath)).toBe(false);
    await expect(withFileLock(lockPath, async () => 42)).resolves.toBe(42);
  });
});
