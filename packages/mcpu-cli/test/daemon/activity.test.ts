import { describe, it, expect } from 'vitest';
import { ActivityLog, ACTIVITY_CAPACITY } from '../../src/daemon/activity.ts';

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
