import { useEffect, useState } from "react";
import { api } from "./api";
import { toast } from "./toast";
import { CurrencyToggle } from "./currency";
import { ThemeToggle } from "./theme";
import { ScopeButton } from "./scope";
import { Agents } from "./Agents";

interface Cfg {
  bridge_url: string; token_set: boolean; token_hint: string | null; trd_env: "SIMULATE" | "REAL"; market: string; security_firm: string; acc_id: string;
  opend_host: string; opend_port: number; enabled: boolean; last_test: { ok: boolean; at: number; summary: string } | null;
}

const STEPS = [
  ["Install moomoo OpenD", <>Download <a href="https://www.moomoo.com/download/OpenAPI" target="_blank" rel="noreferrer">moomoo OpenD</a> on your PC or a small server, log in with your moomoo Malaysia account. It listens on port 11111.</>],
  ["Run the RaisTrade bridge", <>Download <a href="/moomoo-bridge.py" download>moomoo-bridge.py</a>, then:<pre className="settings-pre">{`pip install futu-api fastapi uvicorn
export BRIDGE_TOKEN=$(python -c "import secrets;print(secrets.token_urlsafe(32))")
echo $BRIDGE_TOKEN        # copy this into the form below
uvicorn moomoo-bridge:app --host 127.0.0.1 --port 8787`}</pre>(rename the file to <code>bridge.py</code> if your Python complains about the dash, and use <code>bridge:app</code>.)</>],
  ["Expose it over HTTPS", <>e.g. <code>cloudflared tunnel --url http://127.0.0.1:8787</code> and copy the <code>https://…trycloudflare.com</code> URL. Never expose it over plain http.</>],
  ["Connect", <>Paste the URL and token below, pick Simulate, and press <b>Test connection</b>.</>],
] as const;

export function Settings() {
  const [c, setC] = useState<Cfg | null>(null);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [test, setTest] = useState<{ ok: boolean; steps: { step: string; ok: boolean; detail: string }[] } | null>(null);
  useEffect(() => { api("/api/config/moomoo").then((r) => setC(r.data)).catch((e) => toast.err(e.message)); }, []);
  if (!c) return <div className="panel p-4 text-center text-secondary">Loading settings…</div>;
  const set = <K extends keyof Cfg>(k: K, v: Cfg[K]) => setC({ ...c, [k]: v });
  const save = async (extra: Record<string, unknown> = {}) => {
    setBusy(true);
    try { const r = await api("/api/config/moomoo", { body: { ...c, token: token || undefined, ...extra } }); setC(r.data); setToken(""); toast.ok("Saved"); return true; }
    catch (e) { toast.err((e as Error).message); return false; } finally { setBusy(false); }
  };
  const runTest = async () => {
    if (!(await save())) return;
    setBusy(true); setTest(null);
    try { const r = await api("/api/config/moomoo/test", { method: "POST" }); setTest(r); } catch (e) { toast.err((e as Error).message); } finally { setBusy(false); }
  };
  return (
    <div className="row g-3">
      <div className="col-xl-8"><Agents /></div>

      <div className="col-xl-4">
        <div className="panel p-3 mb-3">
          <h6 className="fw-bold">How it fits together</h6>
          <div className="small agent-flow">
            <div><b>moomoo</b> servers</div><div>⇅</div>
            <div><b>OpenD</b> on your Rocky Linux host · logged in to moomoo MY</div><div>⇅ localhost:11111 (official moomoo SDK)</div>
            <div><b>raistrade-agent</b> (Rust service)</div><div>⇡ outbound HTTPS only</div>
            <div><b>RaisTrade</b> — status, checks, and later orders</div>
          </div>
        </div>
        <div className="panel p-3 mb-3">
          <h6 className="fw-bold">What's connected today</h6>
          <ul className="small text-secondary ps-3 mb-0">
            <li>Live agent status, host details and OpenD reachability.</li>
            <li>On-demand checks: moomoo login, accounts, funds, positions, market data, and the full order cycle in the <b>paper</b> account.</li>
            <li>Robots still trade the RaisTrade simulator. Routing robot orders through the agent comes next and will start in paper mode.</li>
          </ul>
        </div>
        <div className="panel p-3">
          <h6 className="fw-bold">Preferences</h6>
          <div className="d-flex flex-column gap-2 small">
            <div className="d-flex align-items-center justify-content-between">Display currency <CurrencyToggle /></div>
            <div className="d-flex align-items-center justify-content-between">Theme <ThemeToggle /></div>
            <div className="d-flex align-items-center justify-content-between">Markets shown <ScopeButton /></div>
          </div>
        </div>
      </div>
    </div>
  );
}
