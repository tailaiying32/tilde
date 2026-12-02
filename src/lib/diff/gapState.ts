// Remembers which unchanged diff gaps a user opened or closed in each chat,
// scoped by comparison and file path, capped per LRU session limit.

const KEY = "tilde.diffGaps";
const MAX_SESSIONS = 40;

type StoredSession = {
  opened: Record<string, number[]>;
  closed: Record<string, number[]>;
  at: number;
};

type StoredGaps = Record<string, StoredSession>;

function toMap(rec: unknown): Map<string, ReadonlySet<number>> {
  const out = new Map<string, ReadonlySet<number>>();
  if (!rec || typeof rec !== "object") return out;
  for (const [k, list] of Object.entries(rec as Record<string, unknown>)) {
    if (!Array.isArray(list)) continue;
    const nums = list.filter((n): n is number => typeof n === "number" && Number.isInteger(n) && n >= 0);
    if (nums.length) out.set(k, new Set(nums));
  }
  return out;
}

function toRecord(map: Map<string, ReadonlySet<number>>): Record<string, number[]> {
  const out: Record<string, number[]> = {};
  for (const [k, set] of map) {
    if (set.size > 0) out[k] = [...set].sort((a, b) => a - b);
  }
  return out;
}

function readAll(): StoredGaps {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "{}") as unknown;
    return raw && typeof raw === "object" ? (raw as StoredGaps) : {};
  } catch {
    return {};
  }
}

export function loadGapState(sessionId: string): {
  opened: Map<string, ReadonlySet<number>>;
  closed: Map<string, ReadonlySet<number>>;
} {
  const all = readAll();
  const entry = all[sessionId];
  if (!entry || typeof entry !== "object") {
    return { opened: new Map(), closed: new Map() };
  }
  return {
    opened: toMap(entry.opened),
    closed: toMap(entry.closed),
  };
}

export function saveGapState(
  sessionId: string,
  opened: Map<string, ReadonlySet<number>>,
  closed: Map<string, ReadonlySet<number>>,
): void {
  try {
    const all = readAll();
    const openedRec = toRecord(opened);
    const closedRec = toRecord(closed);
    if (Object.keys(openedRec).length === 0 && Object.keys(closedRec).length === 0) {
      delete all[sessionId];
    } else {
      all[sessionId] = { opened: openedRec, closed: closedRec, at: Date.now() };
      const keys = Object.keys(all);
      if (keys.length > MAX_SESSIONS) {
        keys.sort((a, b) => (all[b]?.at ?? 0) - (all[a]?.at ?? 0));
        for (const drop of keys.slice(MAX_SESSIONS)) delete all[drop];
      }
    }
    localStorage.setItem(KEY, JSON.stringify(all));
  } catch {
    // Storage unavailable or full; in-memory state still holds.
  }
}
