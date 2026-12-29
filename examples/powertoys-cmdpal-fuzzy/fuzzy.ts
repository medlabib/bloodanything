// TypeScript reference for Microsoft PowerToys CmdPal FuzzyStringMatcher.
// Compatible with Node.js v22 `--experimental-strip-types`.

export const MAX_LIMIT = 1000;
const MAX_DP_AREA = 2_147_483_647;

export interface RankInput {
  query: string;
  contiguous: boolean;
  limit: number;
  items: string[];
}

export interface RankEntry {
  i: number;
  s: number;
  p: number[];
}

export interface RankResult {
  hits: number;
  top: RankEntry[];
}

export function foldChar(c: number): number {
  if (c === 92) return 47;
  if ((c >= 97 && c <= 122) || (c >= 0xe0 && c <= 0xfe && c !== 0xf7)) return c - 32;
  return c;
}

export function isUpper(c: number): boolean {
  return (c >= 65 && c <= 90) || (c >= 0xc0 && c <= 0xde && c !== 0xd7) || c === 304;
}

function computeCharScore(
  qRaw: number,
  hasPrev: boolean,
  tPrev: number,
  tCurr: number,
  seqLen: number,
): number {
  let score = 1 + (seqLen > 0 ? seqLen * 5 : 0) + (qRaw === tCurr ? 1 : 0);
  if (!hasPrev) return score + 8;
  if (tPrev === 47 || tPrev === 92) return score + 5;
  if (
    tPrev === 95 || tPrev === 45 || tPrev === 46 || tPrev === 32 ||
    tPrev === 39 || tPrev === 34 || tPrev === 58
  ) {
    return score + 4;
  }
  if (seqLen === 0 && isUpper(tCurr)) return score + 2;
  return score;
}

function canMatchSubsequence(qFold: Int32Array, tFold: Int32Array): boolean {
  let qi = 0;
  const qLen = qFold.length;
  for (let ti = 0; ti < tFold.length; ti++) {
    if (qi < qLen && qFold[qi] === tFold[ti]) qi++;
  }
  return qi === qLen;
}

function toCodeUnits(s: string): [Int32Array, Int32Array] {
  const n = s.length;
  const raw = new Int32Array(n);
  const fold = new Int32Array(n);
  for (let i = 0; i < n; i++) {
    const c = s.charCodeAt(i);
    raw[i] = c;
    fold[i] = foldChar(c);
  }
  return [raw, fold];
}

function scoreNonContiguous(
  qRaw: Int32Array,
  qFold: Int32Array,
  tRaw: Int32Array,
  tFold: Int32Array,
): [number, number[]] {
  const qLen = qRaw.length;
  const tLen = tRaw.length;
  if (qLen === 0 || tLen < qLen || !canMatchSubsequence(qFold, tFold)) return [0, []];
  const area = qLen * tLen;
  if (area <= 0 || area > MAX_DP_AREA) return [0, []];
  const words = new Uint32Array((area + 31) >>> 5);
  const scores = new Int32Array(tLen);
  const seqLens = new Int32Array(tLen);

  for (let qi = 0; qi < qLen; qi++) {
    const qCh = qRaw[qi];
    const qCf = qFold[qi];
    let leftScore = 0;
    let diagScore = 0;
    let diagSeq = 0;
    const firstRow = qi === 0;
    const rowBase = qi * tLen;
    for (let ti = 0; ti < tLen; ti++) {
      const upScore = scores[ti];
      const upSeq = seqLens[ti];
      let charScore = 0;
      if ((diagScore !== 0 || firstRow) && qCf === tFold[ti]) {
        charScore = computeCharScore(qCh, ti !== 0, ti !== 0 ? tRaw[ti - 1] : 0, tRaw[ti], diagSeq);
      }
      const cand = diagScore + charScore;
      if (charScore !== 0 && cand >= leftScore) {
        scores[ti] = cand;
        seqLens[ti] = diagSeq + 1;
        const idx = rowBase + ti;
        words[idx >>> 5] |= 1 << (idx & 31);
      } else {
        scores[ti] = leftScore;
        seqLens[ti] = 0;
      }
      leftScore = scores[ti];
      diagScore = upScore;
      diagSeq = upSeq;
    }
    if (leftScore === 0) return [0, []];
  }

  const finalScore = scores[tLen - 1];
  if (finalScore === 0) return [0, []];
  const positions: number[] = [];
  let q = qLen - 1;
  let t = tLen - 1;
  while (true) {
    const idx = q * tLen + t;
    if (((words[idx >>> 5] >>> (idx & 31)) & 1) === 0) {
      if (t === 0) break;
      t--;
    } else {
      positions.push(t);
      if (q === 0 || t === 0) break;
      q--;
      t--;
    }
  }
  positions.reverse();
  return [finalScore, positions];
}

function scoreContiguous(
  qRaw: Int32Array,
  qFold: Int32Array,
  tRaw: Int32Array,
  tFold: Int32Array,
): [number, number[]] {
  const qLen = qRaw.length;
  const tLen = tRaw.length;
  if (qLen === 0 || tLen < qLen) return [0, []];
  let bestScore = 0;
  let bestStart = -1;
  const maxStart = tLen - qLen;
  for (let start = 0; start <= maxStart; start++) {
    let ok = true;
    for (let i = 0; i < qLen; i++) {
      if (tFold[start + i] !== qFold[i]) {
        ok = false;
        break;
      }
    }
    if (!ok) continue;
    let score = 0;
    for (let i = 0; i < qLen; i++) {
      const ti = start + i;
      score += computeCharScore(qRaw[i], ti !== 0, ti !== 0 ? tRaw[ti - 1] : 0, tRaw[ti], i);
    }
    if (score >= bestScore) {
      bestScore = score;
      bestStart = start;
    }
  }
  if (bestStart < 0 || bestScore === 0) return [0, []];
  const positions: number[] = new Array(qLen);
  for (let i = 0; i < qLen; i++) positions[i] = bestStart + i;
  return [bestScore, positions];
}

export function rankParsed(input: RankInput): RankResult {
  const [qRaw, qFold] = toCodeUnits(input.query);
  const matches: RankEntry[] = [];
  for (let i = 0; i < input.items.length; i++) {
    const [tRaw, tFold] = toCodeUnits(input.items[i]);
    const [s, p] = input.contiguous
      ? scoreContiguous(qRaw, qFold, tRaw, tFold)
      : scoreNonContiguous(qRaw, qFold, tRaw, tFold);
    if (s > 0) matches.push({ i, s, p });
  }
  matches.sort((a, b) => (b.s !== a.s ? b.s - a.s : a.i - b.i));
  return { hits: matches.length, top: matches.slice(0, input.limit) };
}

export function rankCommands(payloadJson: string): string {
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
  if (typeof obj.query !== "string") throw new Error("invalid query");
  if (typeof obj.contiguous !== "boolean") throw new Error("invalid contiguous");
  if (typeof obj.limit !== "number" || !Number.isSafeInteger(obj.limit) || obj.limit < 0 || obj.limit > MAX_LIMIT) {
    throw new Error("invalid limit");
  }
  if (!Array.isArray(obj.items) || !obj.items.every((x) => typeof x === "string")) {
    throw new Error("invalid items");
  }
  return JSON.stringify(
    rankParsed({
      query: obj.query,
      contiguous: obj.contiguous,
      limit: obj.limit,
      items: obj.items as string[],
    }),
  );
}
