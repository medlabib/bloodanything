// TypeScript reference for librespot-audio RangeSet & streaming read-ahead simulator.
// Compatible with Node.js v22 `--experimental-strip-types`.

export const MAX_FILE_SIZE = 1_073_741_824;

export type StreamOp =
  | { op: "req" | "recv" | "drop" | "evict"; start: number; len: number }
  | { op: "seek"; pos: number };

export interface StreamInput {
  fileSize: number;
  readAhead: number;
  events: StreamOp[];
}

export interface StreamSummary {
  dl: number;
  req: number;
  n: number;
  avail: number;
  gaps: number;
  ready: number;
  peak: number;
  iv: Array<[number, number]>;
}

function isSafeInt(v: unknown): v is number {
  return typeof v === "number" && Number.isSafeInteger(v);
}

export class RangeSet {
  ranges: Array<[number, number]>;

  constructor(initial?: Array<[number, number]>) {
    this.ranges = initial ? initial.map(([s, l]) => [s, l]) : [];
  }

  totalLen(): number {
    let total = 0;
    for (let i = 0; i < this.ranges.length; i++) {
      total += this.ranges[i][1];
    }
    return total;
  }

  containedLengthFromValue(value: number): number {
    for (let i = 0; i < this.ranges.length; i++) {
      const [start, length] = this.ranges[i];
      if (value < start) {
        return 0;
      }
      if (start <= value && value < start + length) {
        return start + length - value;
      }
    }
    return 0;
  }

  addRange(start: number, length: number): void {
    if (length === 0) {
      return;
    }
    const end = start + length;
    for (let i = 0; i < this.ranges.length; i++) {
      const [rs, rl] = this.ranges[i];
      const re = rs + rl;
      if (end < rs) {
        this.ranges.splice(i, 0, [start, length]);
        return;
      }
      if (start <= re && rs <= end) {
        let ns = start;
        let ne = end;
        while (i < this.ranges.length && this.ranges[i][0] <= ne) {
          const [cs, cl] = this.ranges.splice(i, 1)[0];
          if (cs < ns) ns = cs;
          if (cs + cl > ne) ne = cs + cl;
        }
        this.ranges.splice(i, 0, [ns, ne - ns]);
        return;
      }
    }
    this.ranges.push([start, length]);
  }

  addRangeSet(other: RangeSet): void {
    for (let i = 0; i < other.ranges.length; i++) {
      this.addRange(other.ranges[i][0], other.ranges[i][1]);
    }
  }

  subtractRange(start: number, length: number): void {
    if (length === 0) {
      return;
    }
    const end = start + length;
    const initialLen = this.ranges.length;
    for (let i = 0; i < initialLen; i++) {
      const [rs, rl] = this.ranges[i];
      const re = rs + rl;
      if (end <= rs) {
        return;
      }
      if (start <= rs && rs < end) {
        while (i < this.ranges.length && this.ranges[i][0] + this.ranges[i][1] <= end) {
          this.ranges.splice(i, 1);
        }
        if (i < this.ranges.length && this.ranges[i][0] < end) {
          const cur = this.ranges[i];
          cur[1] -= end - cur[0];
          cur[0] = end;
        }
        return;
      }
      if (end < re) {
        this.ranges[i] = [end, re - end];
        this.ranges.splice(i, 0, [rs, start - rs]);
        return;
      }
      if (start < re) {
        this.ranges[i][1] = start - rs;
      }
    }
  }

  subtractRangeSet(other: RangeSet): void {
    for (let i = 0; i < other.ranges.length; i++) {
      this.subtractRange(other.ranges[i][0], other.ranges[i][1]);
    }
  }

  minus(other: RangeSet): RangeSet {
    const res = new RangeSet(this.ranges);
    res.subtractRangeSet(other);
    return res;
  }
}

export function simulateParsed(input: StreamInput): StreamSummary {
  const downloaded = new RangeSet();
  const requested = new RangeSet();
  let cursor = 0;
  let gaps = 0;
  let ready = 0;
  let peak = 0;

  for (let i = 0; i < input.events.length; i++) {
    const ev = input.events[i];
    if (ev.op === "req") {
      const probe = new RangeSet();
      probe.addRange(ev.start, ev.len);
      requested.addRangeSet(probe.minus(downloaded));
    } else if (ev.op === "recv") {
      downloaded.addRange(ev.start, ev.len);
      requested.subtractRange(ev.start, ev.len);
    } else if (ev.op === "drop") {
      requested.subtractRange(ev.start, ev.len);
    } else if (ev.op === "evict") {
      downloaded.subtractRange(ev.start, ev.len);
    } else {
      cursor = ev.pos;
      const window = Math.min(input.readAhead, input.fileSize - cursor);
      const probe = new RangeSet();
      probe.addRange(cursor, window);
      const unfetched = probe.minus(downloaded).minus(requested);
      gaps += unfetched.totalLen();
      if (downloaded.containedLengthFromValue(cursor) >= window) {
        ready += 1;
      }
    }
    if (downloaded.ranges.length > peak) {
      peak = downloaded.ranges.length;
    }
  }

  return {
    dl: downloaded.totalLen(),
    req: requested.totalLen(),
    n: downloaded.ranges.length,
    avail: downloaded.containedLengthFromValue(cursor),
    gaps,
    ready,
    peak,
    iv: downloaded.ranges.slice(0, 8),
  };
}

export function simulateAudioStream(payloadJson: string): string {
  let data: unknown;
  try {
    data = JSON.parse(payloadJson);
  } catch {
    throw new Error("invalid JSON payload");
  }
  if (data === null || typeof data !== "object" || Array.isArray(data)) {
    throw new Error("expected JSON object");
  }
  const obj = data as Record<string, unknown>;
  const fileSize = obj.file_size;
  if (!isSafeInt(fileSize) || fileSize < 1 || fileSize > MAX_FILE_SIZE) {
    throw new Error("invalid file_size");
  }
  const readAhead = obj.read_ahead;
  if (!isSafeInt(readAhead) || readAhead < 0 || readAhead > fileSize) {
    throw new Error("invalid read_ahead");
  }
  const rawEvents = obj.events;
  if (!Array.isArray(rawEvents)) {
    throw new Error("invalid events");
  }

  const events: StreamOp[] = [];
  for (let i = 0; i < rawEvents.length; i++) {
    const raw = rawEvents[i];
    if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
      throw new Error("invalid events");
    }
    const ev = raw as Record<string, unknown>;
    const op = ev.op;
    if (op === "req" || op === "recv" || op === "drop" || op === "evict") {
      const start = ev.start;
      const len = ev.len;
      if (!isSafeInt(start) || !isSafeInt(len) || start < 0 || len < 0) {
        throw new Error("invalid event");
      }
      if (start > fileSize || len > fileSize - start) {
        throw new Error("invalid event");
      }
      events.push({ op, start, len });
    } else if (op === "seek") {
      const pos = ev.pos;
      if (!isSafeInt(pos) || pos < 0 || pos > fileSize) {
        throw new Error("invalid event");
      }
      events.push({ op: "seek", pos });
    } else {
      throw new Error("invalid event");
    }
  }

  return JSON.stringify(simulateParsed({ fileSize, readAhead, events }));
}
