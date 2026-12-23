import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  ActivityLog, ACTIVITY_CAPACITY, activityLog, appendActivityFile, getActivityLogPath, recordActivity,
} from '../../src/daemon/activity.ts';

function fill(log: ActivityLog, count: number) {
  for (let i = 0; i < count; i++) {
    log.record({ type: 'call', server: 's', tool: `t${i}`, ok: true, durationMs: i });
  }
}

describe('ActivityLog', () => {
  it('assigns increasing seq and a timestamp', () => {
    const log = new ActivityLog();
    const a = log.record({ type: 'connect', server: 's', connectionId: 1 });
    const b = log.record({ type: 'disconnect', server: 's', connectionId: 1 });
    expect(a.seq).toBe(1);
    expect(b.seq).toBe(2);
    expect(typeof a.ts).toBe('number');
    expect(log.list()).toEqual({ events: [a, b], lastSeq: 2 });
  });

  it('returns events after a seq, oldest first, capped by limit', () => {
    const log = new ActivityLog();
    fill(log, 10);
    const page = log.list({ after: 3, limit: 4 });
    expect(page.events.map(e => e.seq)).toEqual([4, 5, 6, 7]);
    expect(page.lastSeq).toBe(7);

    const next = log.list({ after: page.lastSeq, limit: 4 });
    expect(next.events.map(e => e.seq)).toEqual([8, 9, 10]);
  });

  it('returns the newest events when no after is given', () => {
    const log = new ActivityLog();
    fill(log, 10);
    expect(log.list({ limit: 3 }).events.map(e => e.seq)).toEqual([8, 9, 10]);
  });

  it('returns no events and the latest seq when caught up', () => {
    const log = new ActivityLog();
    fill(log, 5);
    expect(log.list({ after: 5 })).toEqual({ events: [], lastSeq: 5 });
    expect(new ActivityLog().list()).toEqual({ events: [], lastSeq: 0 });
  });

  it('keeps only the last 1000 events', () => {
    const log = new ActivityLog();
    fill(log, ACTIVITY_CAPACITY + 50);
    const all = log.list({ after: 0, limit: 5000 });
    expect(ACTIVITY_CAPACITY).toBe(1000);
    expect(all.events).toHaveLength(1000);
    expect(all.events[0].seq).toBe(51);
    expect(all.lastSeq).toBe(1050);
  });

  it('clamps limit to at least 1', () => {
    const log = new ActivityLog();
    fill(log, 3);
    expect(log.list({ limit: 0 }).events.map(e => e.seq)).toEqual([3]);
  });
});

describe('activity file', () => {
  let stateDir: string;
  let originalState: string | undefined;

  beforeEach(() => {
    stateDir = mkdtempSync(join(tmpdir(), 'mcpu-activity-'));
    originalState = process.env.XDG_STATE_HOME;
    process.env.XDG_STATE_HOME = stateDir;
  });

  afterEach(() => {
    process.env.XDG_STATE_HOME = originalState;
    rmSync(stateDir, { recursive: true, force: true });
  });

  const readLines = (path = getActivityLogPath()) =>
    readFileSync(path, 'utf-8').trim().split('\n').map(line => JSON.parse(line));

  it('lives under XDG_STATE_HOME/mcpu', () => {
    expect(getActivityLogPath()).toBe(join(stateDir, 'mcpu', 'activity.jsonl'));
  });

  it('recordActivity appends a JSON line and keeps the in-memory event', () => {
    const { lastSeq } = activityLog.list();
    recordActivity({ type: 'call', server: 's', tool: 't', connectionId: 4, durationMs: 12, ok: true });
    recordActivity({ type: 'stderr', server: 's', message: 'hello' });

    expect(readLines()).toEqual([
      { ts: expect.any(Number), pid: process.pid, cwd: process.cwd(), type: 'call', server: 's', tool: 't', durationMs: 12, ok: true },
      { ts: expect.any(Number), pid: process.pid, cwd: process.cwd(), type: 'stderr', server: 's', message: 'hello' },
    ]);
    expect(activityLog.list({ after: lastSeq }).events).toHaveLength(2);
    expect((statSync(getActivityLogPath()).mode & 0o777)).toBe(0o600);
  });

  it('rotates to activity.1.jsonl once the file reaches the size limit', () => {
    const event = { seq: 1, ts: 1, type: 'connect' as const, server: 's' };
    appendActivityFile(event, 1000);
    appendActivityFile({ ...event, server: 'x'.repeat(1000) }, 1000);
    appendActivityFile({ ...event, server: 'after' }, 1000);

    const rotated = join(stateDir, 'mcpu', 'activity.1.jsonl');
    expect(readLines(rotated).map(e => e.server)).toEqual(['s', 'x'.repeat(1000)]);
    expect(readLines().map(e => e.server)).toEqual(['after']);
  });

  it('never throws when the log cannot be written', () => {
    // A file where the state directory should be makes mkdir fail.
    const blocked = join(stateDir, 'blocked');
    writeFileSync(blocked, '');
    process.env.XDG_STATE_HOME = blocked;

    expect(() => recordActivity({ type: 'error', server: 's', message: 'boom' })).not.toThrow();
    expect(existsSync(join(blocked, 'mcpu'))).toBe(false);
  });
});
