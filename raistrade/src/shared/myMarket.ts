// Real Bursa Malaysia clock (Malaysia time, UTC+8, no daylight saving): two sessions with a lunch break,
// pre-opening / pre-closing call auctions and "trading at last". No extended or overnight session.

export type MYPhase = "open" | "pre" | "break" | "preclose" | "tal" | "closed";

/** Bursa Malaysia market holidays (YYYY-MM-DD, Malaysia date). Check Bursa's published calendar each year. */
const HOLIDAYS: Record<string, string> = {
  "2026-11-09": "Deepavali (observed)", "2026-12-25": "Christmas",
};

export interface MYMarket { phase: MYPhase; label: string; detail: string; nextOpen: number; closesAt: number | null; holiday: string | null }

const MYT = 8 * 3600_000;
const myParts = (ts: number) => { const d = new Date(ts + MYT); return { y: d.getUTCFullYear(), m: d.getUTCMonth() + 1, d: d.getUTCDate(), mins: d.getUTCHours() * 60 + d.getUTCMinutes(), dow: d.getUTCDay() }; };
const key = (y: number, m: number, d: number) => `${y}-${String(m).padStart(2, "0")}-${String(d).padStart(2, "0")}`;
/** Timestamp of a Malaysia wall-clock time. */
const myTime = (y: number, m: number, d: number, mins: number) => Date.UTC(y, m - 1, d, 0, mins) - MYT;
const isTradingDay = (y: number, m: number, d: number, dow: number) => dow >= 1 && dow <= 5 && !HOLIDAYS[key(y, m, d)];

// Session boundaries in minutes after midnight, Malaysia time.
const MORNING = [540, 750] as const, AFTERNOON = [870, 1005] as const, PRECLOSE_END = 1010, CLOSE = 1020;

/** Next continuous-trading start (9:00 or 2:30 PM) strictly after `ts`. */
function nextOpen(ts: number) {
  for (let i = 0; i < 14; i++) {
    const p = myParts(ts + i * 86_400_000);
    if (!isTradingDay(p.y, p.m, p.d, p.dow)) continue;
    for (const start of [MORNING[0], AFTERNOON[0]]) { const t = myTime(p.y, p.m, p.d, start); if (t > ts) return t; }
  }
  return ts + 86_400_000;
}

export function myMarket(now = Date.now()): MYMarket {
  const p = myParts(now), k = key(p.y, p.m, p.d), holiday = HOLIDAYS[k] ?? null, no = nextOpen(now), at = (mins: number) => myTime(p.y, p.m, p.d, mins);
  if (!isTradingDay(p.y, p.m, p.d, p.dow))
    return { phase: "closed", label: "Closed", detail: holiday ? `Malaysian market holiday: ${holiday}` : "Weekend — Bursa Malaysia is closed", nextOpen: no, closesAt: null, holiday };
  const t = p.mins;
  if (t >= MORNING[0] && t < MORNING[1]) return { phase: "open", label: "Open", detail: "Morning session until 12:30 PM Malaysia time", nextOpen: no, closesAt: at(MORNING[1]), holiday };
  if (t >= AFTERNOON[0] && t < AFTERNOON[1]) return { phase: "open", label: "Open", detail: "Afternoon session until 4:45 PM Malaysia time", nextOpen: no, closesAt: at(AFTERNOON[1]), holiday };
  if (t >= 510 && t < MORNING[0] || t >= 840 && t < AFTERNOON[0]) return { phase: "pre", label: "Pre-opening", detail: "Orders queue for the opening auction; nothing fills until the session starts", nextOpen: no, closesAt: null, holiday };
  if (t >= MORNING[1] && t < 840) return { phase: "break", label: "Lunch break", detail: "Bursa Malaysia breaks 12:30–2:30 PM; orders wait for the afternoon session", nextOpen: no, closesAt: null, holiday };
  if (t >= AFTERNOON[1] && t < PRECLOSE_END) return { phase: "preclose", label: "Pre-closing", detail: "Closing auction (4:45–4:50 PM): orders queue to set the closing price", nextOpen: no, closesAt: null, holiday };
  if (t >= PRECLOSE_END && t < CLOSE) return { phase: "tal", label: "Trading at last", detail: "4:50–5:00 PM: trades only at the closing price", nextOpen: no, closesAt: at(CLOSE), holiday };
  return { phase: "closed", label: "Closed", detail: "Closed for the day (no after-hours trading on Bursa Malaysia)", nextOpen: no, closesAt: null, holiday };
}
