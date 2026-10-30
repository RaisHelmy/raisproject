import { useEffect, useRef, useState } from "react";
import Highcharts from "highcharts/highstock";
import { api, fmt } from "./api";
import { chartColors, useTheme } from "./theme";
import { AssetIcon } from "./Watchlist";
import { BY_CODE } from "../shared/market";

// Real moomoo candles for the paper ticket, streamed by the agent from OpenD (not the simulated market).

const KT: [string, string][] = [["K_1M", "1m"], ["K_5M", "5m"], ["K_15M", "15m"], ["K_60M", "1h"], ["K_DAY", "1D"]];

export function AgentChart({ id, symbol: typed }: { id: number; symbol: string }) {
  // Wait until typing stops, so half-typed symbols don't ask the agent for bars.
  const [symbol, setSymbol] = useState(typed);
  useEffect(() => { const t = setTimeout(() => setSymbol(typed), 800); return () => clearTimeout(t); }, [typed]);
  const [ktype, setKtype] = useState("K_1M");
  const [data, setData] = useState<{ candles: number[][]; updated_at: number } | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const el = useRef<HTMLDivElement>(null);
  const chart = useRef<Highcharts.Chart | null>(null);
  const theme = useTheme();
  const ok = /^(US|HK)\.[A-Z0-9.]+$/.test(symbol);

  // Poll the Worker; each call also keeps the chart "wanted" so the agent keeps streaming bars.
  useEffect(() => {
    setData(null); setErr(null);
    if (!ok) return;
    let live = true;
    const load = () => api(`/api/agents/${id}/chart?code=${encodeURIComponent(symbol)}&ktype=${ktype}`)
      .then((r) => { if (live) { setData(r.data); setErr(null); } }).catch((e) => live && setErr((e as Error).message));
    load(); const t = setInterval(load, 10_000);
    return () => { live = false; clearInterval(t); };
  }, [id, symbol, ktype, ok]);

  const candles = data?.candles ?? [];
  const decimals = candles.length && candles.at(-1)![4]! < 10 ? 3 : 2;
  useEffect(() => {
    if (!el.current || !candles.length) { chart.current?.destroy(); chart.current = null; return; }
    const C = chartColors();
    const k = candles.map((c) => c.slice(0, 5));
    const v = candles.map((c) => ({ x: c[0], y: c[5], color: c[4]! >= c[1]! ? C.up + "80" : C.down + "80" }));
    const last = candles.at(-1)![4]!;
    const line = { id: "last", value: last, color: C.accent, width: 1, dashStyle: "Dash" as const, zIndex: 5, label: { text: fmt(last, decimals), align: "right" as const, style: { color: C.accent } } };
    if (chart.current) {
      chart.current.series[0]!.setData(k as any, false); chart.current.series[1]!.setData(v as any, false);
      const ax = chart.current.yAxis[0]!; ax.removePlotLine("last"); ax.addPlotLine(line);
      chart.current.redraw();
      return;
    }
    chart.current = Highcharts.stockChart(el.current, {
      chart: { backgroundColor: "transparent", style: { fontFamily: "inherit" } },
      credits: { enabled: false }, rangeSelector: { enabled: false }, scrollbar: { enabled: false },
      navigator: { enabled: true, height: 28, maskFill: C.accent + "1f", series: { color: C.accent } },
      tooltip: { split: false, shared: true, valueDecimals: decimals, backgroundColor: C.tipBg, borderColor: C.axis, style: { color: C.fg } },
      xAxis: { gridLineColor: C.grid, lineColor: C.axis, labels: { style: { color: C.label } } },
      yAxis: [
        { height: "78%", gridLineColor: C.grid, labels: { style: { color: C.label }, align: "left", x: 4 }, opposite: true, plotLines: [line] },
        { top: "80%", height: "20%", gridLineColor: C.grid, labels: { enabled: false }, opposite: true },
      ],
      plotOptions: { candlestick: { color: C.down, lineColor: C.down, upColor: C.up, upLineColor: C.up }, series: { dataGrouping: { enabled: false } } },
      series: [{ type: "candlestick", id: "k", name: symbol, data: k as any }, { type: "column", name: "Volume", yAxis: 1, data: v as any }],
    });
  }, [data, theme]);
  useEffect(() => () => { chart.current?.destroy(); chart.current = null; }, [symbol, ktype, theme]);

  const age = data ? Math.round((Date.now() - data.updated_at) / 1000) : null;
  return (
    <div className="panel p-2 mb-3">
      <div className="d-flex flex-wrap align-items-center gap-2 px-1 mb-1">
        <AssetIcon code={symbol} />
        <div><div className="fw-bold">{symbol.split(".")[1]} <span className="text-secondary small fw-normal">{BY_CODE[symbol]?.name ?? symbol}</span></div>
          {candles.length > 1 && (() => { const l = candles.at(-1)![4]!, p = candles.at(-2)![4]!, ch = l - p; return <div className={`tabular ${ch >= 0 ? "text-up" : "text-down"}`}><span className="fs-5 fw-semibold">{fmt(l, decimals)}</span> <span className="small">{ch >= 0 ? "+" : ""}{fmt(ch, decimals)} ({((ch / p) * 100).toFixed(2)}%) vs previous bar</span></div>; })()}</div>
        <span className="badge text-bg-success" title="Candles come from moomoo OpenD through your agent — real market prices, not RaisTrade's simulation">📡 moomoo real prices</span>
        <div className="seg seg-sm d-flex ms-auto">{KT.map(([k, l]) => <button key={k} className={ktype === k ? "active" : ""} onClick={() => setKtype(k)}>{l}</button>)}</div>
      </div>
      {!ok ? <div className="small text-secondary p-4 text-center">Chart not available for this stock through moomoo paper yet.</div>
        : candles.length ? <>
            <div ref={el} className="chart-box" />
            <div className="small text-secondary px-1">Updated {age}s ago · refreshes about every 15 s (not tick-by-tick like the moomoo app).{age !== null && age > 120 ? " ⚠ Data is stale — is the agent / OpenD online?" : ""}</div>
          </>
        : <div className="small text-secondary p-4 text-center">{err ? `Chart error: ${err}` : "⏳ Asking your agent for moomoo candles… the first bars arrive in about 15–30 seconds."}</div>}
    </div>
  );
}
