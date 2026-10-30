import { useEffect, useState } from "react";
import { UNIVERSE } from "../shared/market";
import { shariahOf } from "../shared/shariah";
import { AssetIcon } from "./Watchlist";

// Stock picker for agent (moomoo) mode: real stocks only, grouped by market. No simulated prices here —
// the chart next to it shows real moomoo bars.

const TABS: [string, string, string | null][] = [["all", "🌐 All", null], ["US", "🇺🇸 US", "US."], ["MY", "🇲🇾 MY", "MY."], ["HK", "🇭🇰 HK", "HK."]];
const STOCKS = UNIVERSE.filter((i) => i.cls === "stock" && /^(US|MY|HK)\./.test(i.code));

export function AgentWatchlist({ code, onSelect, market = "US" }: { code: string; onSelect: (c: string) => void; market?: "US" | "HK" }) {
  const [tab, setTab] = useState<string>(market);
  useEffect(() => setTab(market), [market]);
  const [q, setQ] = useState("");
  const [halal, setHalal] = useState(false);
  const prefix = TABS.find((t) => t[0] === tab)![2];
  const all = STOCKS.filter((i) => (!prefix || i.code.startsWith(prefix)) && (!q || `${i.code} ${i.name}`.toLowerCase().includes(q.toLowerCase())) && (!halal || shariahOf(i.code).status === "compliant"));
  // "All" puts US first (paper trading works there), then HK, then the long Bursa list.
  const rank = (c: string) => (c.startsWith("US.") ? 0 : c.startsWith("HK.") ? 1 : 2);
  const list = [...all].sort((a, b) => rank(a.code) - rank(b.code)).slice(0, 60);
  // Any moomoo code can be typed, e.g. HK.09988, even if it isn't in RaisTrade's list.
  const typed = q.trim().toUpperCase();
  const custom = new RegExp(`^${market}\\.[A-Z0-9.]+$`).test(typed) && !STOCKS.some((i) => i.code === typed) ? typed : null;
  return (
    <div className="panel">
      <div className="p-2 border-bottom border-secondary-subtle">
        <input className="form-control form-control-sm mb-2" placeholder="Search or type a code (US.TSLA)…" value={q} onChange={(e) => setQ(e.target.value)} />
        <div className="d-flex gap-1 flex-wrap">
          {TABS.map(([k, label]) => <button key={k} className={`chip ${tab === k ? "active" : ""}`} onClick={() => setTab(k)}>{label}</button>)}
          <button className={`chip ${halal ? "active" : ""}`} onClick={() => setHalal((h) => !h)}>☪ Shariah</button>
        </div>
        <div className="small text-secondary mt-1" style={{ fontSize: ".7rem" }}>
          📡 moomoo real prices on the chart · {all.length.toLocaleString()} stock{all.length === 1 ? "" : "s"}{all.length > list.length ? ` · showing ${list.length}, refine search` : ""}
        </div>
      </div>
      <div className="watchlist">
        {custom && (
          <div className={`watch-item d-flex align-items-center gap-2 px-2 py-2 ${custom === code ? "active" : ""}`} onClick={() => onSelect(custom)}>
            <span className="fw-semibold small">➕ Open {custom}</span>
          </div>
        )}
        {list.map((i) => {
          const my = !i.code.startsWith(`${market}.`);
          return (
            <div key={i.code} className={`watch-item d-flex align-items-center gap-2 px-2 py-2 ${i.code === code ? "active" : ""}`} onClick={() => onSelect(i.code)}>
              <AssetIcon code={i.code} />
              <div className="text-truncate flex-grow-1">
                <div className="fw-semibold small">{i.code.split(".")[1]}</div>
                <div className="text-secondary text-truncate" style={{ fontSize: ".72rem" }}>{i.name}</div>
              </div>
              <span className={`badge ${my ? "text-bg-secondary" : "text-bg-success"}`} style={{ fontSize: ".62rem" }} title={my ? `View only — this account trades ${market} stocks. Switch account in the top menu.` : "Paper trading available on this account"}>
                {my ? "view only" : i.code.slice(0, 2)}
              </span>
            </div>
          );
        })}
        {!list.length && !custom && <div className="small text-secondary p-3">No stocks match.</div>}
      </div>
    </div>
  );
}
