import { mkdir, open, readFile, rm, stat } from 'node:fs/promises';
import { dirname } from 'node:path';

/**
 * Cross-process lock file shared with the mcpu dashboard (see notes/dashboard-plan.md, "Write lock").
 * Created exclusively with content `{"pid":<pid>,"ts":<epoch ms>}`.
 */
export interface FileLockOptions {
  staleMs?: number;
  retryMs?: number;
  timeoutMs?: number;
}

const STALE_MS = 30_000;
const RETRY_MS = 25;
const TIMEOUT_MS = 5_000;

const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));

function pidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // EPERM means it exists but belongs to someone else.
    return (error as NodeJS.ErrnoException).code !== 'ESRCH';
  }
}

async function readLock(path: string): Promise<string | undefined> {
  try {
    return await readFile(path, 'utf-8');
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined;
    throw error;
  }
}

/** A lock is stale when its pid is gone or its ts is too old. Unreadable content goes by mtime. */
async function isStale(path: string, content: string, staleMs: number): Promise<boolean> {
  let lock: { pid?: unknown; ts?: unknown } | undefined;
  try {
    lock = JSON.parse(content);
  } catch {
    // Fall through to mtime.
  }
  if (lock && typeof lock.pid === 'number' && typeof lock.ts === 'number') {
    return !pidAlive(lock.pid) || Date.now() - lock.ts > staleMs;
  }
  try {
    return Date.now() - (await stat(path)).mtimeMs > staleMs;
  } catch {
    return false;
  }
}

/** Acquire the lock at `path`; returns a release function. */
export async function acquireFileLock(path: string, options: FileLockOptions = {}): Promise<() => Promise<void>> {
  const { staleMs = STALE_MS, retryMs = RETRY_MS, timeoutMs = TIMEOUT_MS } = options;
  await mkdir(dirname(path), { recursive: true, mode: 0o700 });
  const deadline = Date.now() + timeoutMs;

  for (;;) {
    const content = JSON.stringify({ pid: process.pid, ts: Date.now() });
    try {
      const handle = await open(path, 'wx', 0o600);
      try {
        await handle.writeFile(content, 'utf-8');
      } catch (error) {
        await handle.close();
        await rm(path, { force: true });
        throw error;
      }
      await handle.close();
      return async () => {
        if ((await readLock(path)) === content) {
          await rm(path, { force: true });
        }
      };
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
    }

    const existing = await readLock(path);
    if (existing === undefined) continue;
    if (await isStale(path, existing, staleMs)) {
      // Remove only the lock we judged stale, not one another process just took.
      if ((await readLock(path)) === existing) {
        await rm(path, { force: true });
      }
      continue;
    }
    if (Date.now() >= deadline) {
      throw new Error(`Timed out waiting for lock ${path}. Remove it if no mcpu process is running.`);
    }
    await sleep(retryMs);
  }
}

/** Run `fn` while holding the lock; always releases. */
export async function withFileLock<T>(path: string, fn: () => Promise<T>, options?: FileLockOptions): Promise<T> {
  const release = await acquireFileLock(path, options);
  try {
    return await fn();
  } finally {
    await release();
  }
}
