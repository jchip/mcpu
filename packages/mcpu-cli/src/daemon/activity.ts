/**
 * Activity log: tool calls, errors, stderr, connects and disconnects.
 * Kept in memory for the daemon API, and appended to a JSONL file the dashboard tails.
 */
import { appendFileSync, mkdirSync, renameSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { debuglog } from 'node:util';

const debug = debuglog('mcpu');

export type ActivityType = 'call' | 'error' | 'stderr' | 'connect' | 'disconnect';

export interface ActivityEvent {
  seq: number;
  ts: number;
  type: ActivityType;
  server: string;
  tool?: string;
  connectionId?: number;
  durationMs?: number;
  ok?: boolean;
  message?: string;
}

export type ActivityInput = Omit<ActivityEvent, 'seq' | 'ts'>;

export const ACTIVITY_CAPACITY = 1000;
export const ACTIVITY_DEFAULT_LIMIT = 100;

export class ActivityLog {
  private events: ActivityEvent[] = [];
  private seq = 0;
  private readonly capacity: number;

  constructor(capacity = ACTIVITY_CAPACITY) {
    this.capacity = capacity;
  }

  record(input: ActivityInput): ActivityEvent {
    const event: ActivityEvent = { seq: ++this.seq, ts: Date.now(), ...input };
    this.events.push(event);
    if (this.events.length > this.capacity) {
      this.events.shift();
    }
    return event;
  }

  /**
   * With `after`, returns the oldest `limit` events newer than it, so callers can page forward.
   * Without it, returns the newest `limit` events. Events are always in seq order.
   * `lastSeq` is the seq of the last returned event, or the latest seq when none are returned.
   */
  list(options: { after?: number; limit?: number } = {}): { events: ActivityEvent[]; lastSeq: number } {
    const limit = Math.min(Math.max(options.limit ?? ACTIVITY_DEFAULT_LIMIT, 1), this.capacity);
    let events: ActivityEvent[];
    if (options.after !== undefined) {
      const after = options.after;
      events = this.events.filter(e => e.seq > after).slice(0, limit);
    } else {
      events = this.events.slice(-limit);
    }
    const lastSeq = events.length > 0 ? events[events.length - 1].seq : this.seq;
    return { events, lastSeq };
  }
}

export const activityLog = new ActivityLog();

export const ACTIVITY_FILE_MAX_BYTES = 5 * 1024 * 1024;

export function getActivityLogPath(): string {
  const stateHome = process.env.XDG_STATE_HOME || join(homedir(), '.local', 'state');
  return join(stateHome, 'mcpu', 'activity.jsonl');
}

/** Append one event as a JSON line, rotating to activity.1.jsonl at maxBytes. Never throws. */
export function appendActivityFile(event: ActivityEvent, maxBytes = ACTIVITY_FILE_MAX_BYTES): void {
  try {
    const path = getActivityLogPath();
    mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
    try {
      if (statSync(path).size >= maxBytes) {
        renameSync(path, path.replace(/\.jsonl$/, '.1.jsonl'));
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    const { ts, type, server, tool, durationMs, ok, message } = event;
    const line = JSON.stringify({ ts, pid: process.pid, cwd: process.cwd(), type, server, tool, durationMs, ok, message });
    appendFileSync(path, line + '\n', { mode: 0o600 });
  } catch (error) {
    debug('activity log write failed: %s', error);
  }
}

export function recordActivity(input: ActivityInput): ActivityEvent {
  const event = activityLog.record(input);
  appendActivityFile(event);
  return event;
}
