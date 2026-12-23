/**
 * In-memory activity log for the dashboard: tool calls, errors, stderr, connects and disconnects.
 */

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

export function recordActivity(input: ActivityInput): ActivityEvent {
  return activityLog.record(input);
}
