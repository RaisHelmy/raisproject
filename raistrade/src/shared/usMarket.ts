// Real US stock market clock (New York time): regular session, pre-market, after-hours, moomoo's overnight
// session, weekends and NYSE holidays. Used to tell users when the REAL market is closed — RaisTrade's
// simulated market keeps moving 24/7, which is easy to mistake for live trading.

export type USPhase = "open" | "pre" | "after" | "overnight" | "closed";

/** NYSE full-day holidays (YYYY-MM-DD, New York date). */
const HOLIDAYS: Record<string, string> = {
  "2026-01-01": "New Year's Day", "2026-01-19": "Martin Luther King Jr. Day", "2026-02-16": "Presidents' Day", "2026-04-03": "Good Friday",
  "2026-05-25": "Memorial Day", "2026-06-19": "Juneteenth", "2026-07-03": "Independence Day (observed)", "2026-09-07": "Labor Day",
  "2026-11-26": "Thanksgiving", "2026-12-25": "Christmas",
  "2027-01-01": "New Year's Day", "2027-01-18": "Martin Luther King Jr. Day", "2027-02-15": "Presidents' Day", "2027-03-26": "Good Friday",
  "2027-05-31": "Memorial Day", "2027-06-18": "Juneteenth", "2027-07-05": "Independence Day (observed)", "2027-09-06": "Labor Day",
  "2027-11-25": "Thanksgiving", "2027-12-24": "Christmas (observed)",
};
/** Early closes at 13:00 New York. */
const EARLY_CLOSE: Record<string, true> = { "2026-11-27": true, "2026-12-24": true, "2027-11-26": true };

const fmt = new Intl.DateTimeFormat("en-US", { timeZone: "America/New_York", year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", weekday: "short", hourCycle: "h23" });

/** New York wall-clock parts of a timestamp. */
export function nyParts(ts: number) {
  const p = Object.fromEntries(fmt.formatToParts(new Date(ts)).map((x) => [x.type, x.value]));
  return { y: +p.year!, m: +p.month!, d: +p.day!, h: +p.hour! % 24, mi: +p.minute!, dow: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"].indexOf(p.weekday!) };
}
const key = (y: number, m: number, d: number) => `${y}-${String(m).padStart(2, "0")}-${String(d).padStart(2, "0")}`;

/** Timestamp of a New York wall-clock time (handles daylight saving). */
export function nyTime(y: number, m: number, d: number, h: number, mi: number) {
  let ts = Date.UTC(y, m - 1, d, h, mi) + 5 * 3600_000;
  for (let i = 0; i < 3; i++) {
    const p = nyParts(ts);
    const diff = (Date.UTC(p.y, p.m - 1, p.d, p.h, p.mi) - Date.UTC(y, m - 1, d, h, mi));
    if (!diff) break;
    ts -= diff;
  }
  return ts;
}

const isTradingDay = (y: number, m: number, d: number, dow: number) => dow >= 1 && dow <= 5 && !HOLIDAYS[key(y, m, d)];

/** Next regular-session open strictly after `ts` (or the current one's open if before 09:30 today). */
function nextOpen(ts: number) {
  for (let i = 0; i < 14; i++) {
    const p = nyParts(ts + i * 86_400_000);
    if (!isTradingDay(p.y, p.m, p.d, p.dow)) continue;
    const open = nyTime(p.y, p.m, p.d, 9, 30);
    if (open > ts) return open;
  }
  return ts + 86_400_000;
}

export interface USMarket { phase: USPhase; label: string; detail: string; nextOpen: number; closesAt: number | null; holiday: string | null }

export function usMarket(now = Date.now()): USMarket {
  const p = nyParts(now), mins = p.h * 60 + p.mi, k = key(p.y, p.m, p.d);
  const holiday = HOLIDAYS[k] ?? null, trading = isTradingDay(p.y, p.m, p.d, p.dow);
  const closeMin = EARLY_CLOSE[k] ? 13 * 60 : 16 * 60;
  const no = nextOpen(now);
  if (trading && mins >= 570 && mins < closeMin)
    return { phase: "open", label: "Open", detail: `Regular session until ${EARLY_CLOSE[k] ? "1:00" : "4:00"} PM New York`, nextOpen: no, closesAt: nyTime(p.y, p.m, p.d, Math.floor(closeMin / 60), closeMin % 60), holiday };
  if (trading && mins >= 240 && mins < 570)
    return { phase: "pre", label: "Pre-market", detail: "Extended hours (4:00–9:30 AM New York): thin trading; regular orders wait for the open", nextOpen: no, closesAt: null, holiday };
  if (trading && mins >= closeMin && mins < 20 * 60)
    return { phase: "after", label: "After-hours", detail: "Extended hours (until 8:00 PM New York): thin trading; regular orders wait for the next open", nextOpen: no, closesAt: null, holiday };
  // moomoo's overnight session: Sun 8 PM → Fri 4 AM New York (selected stocks only).
  const overnight = (p.dow >= 0 && p.dow <= 4 && mins >= 20 * 60) || (p.dow >= 1 && p.dow <= 5 && mins < 240);
  if (overnight && !holiday)
    return { phase: "overnight", label: "Overnight", detail: "moomoo 24-hour session (selected stocks, very thin); regular orders wait for the open", nextOpen: no, closesAt: null, holiday };
  return { phase: "closed", label: "Closed", detail: holiday ? `US holiday: ${holiday}` : p.dow === 0 || p.dow === 6 ? "Weekend — the US stock market is closed" : "Closed", nextOpen: no, closesAt: null, holiday };
}

/** "2d 3h", "4h 20m", "12m". */
export function untilText(ms: number) {
  const m = Math.max(0, Math.round(ms / 60_000)), d = Math.floor(m / 1440), h = Math.floor((m % 1440) / 60), mi = m % 60;
  return d ? `${d}d ${h}h` : h ? `${h}h ${mi}m` : `${mi}m`;
}
