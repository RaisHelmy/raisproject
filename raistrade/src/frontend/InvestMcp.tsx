import { useEffect, useState } from "react";
import { api } from "./api";
import { toast } from "./toast";

// 🤖 Invest MCP: connect Claude Code / ChatGPT / GitHub Copilot to RaisTrade and paste a ready-made prompt.

interface St { enabled: boolean; hint?: string; write?: boolean; created_at?: number; token?: string }

const copy = (t: string) => { navigator.clipboard?.writeText(t); toast.ok("Copied"); };
function Code({ children }: { children: string }) {
  return (
    <div className="position-relative mb-2">
      <pre className="small p-2 pe-5 rounded border mb-0" style={{ whiteSpace: "pre-wrap", wordBreak: "break-all", background: "var(--bs-tertiary-bg)" }}>{children}</pre>
      <button className="btn btn-sm btn-outline-secondary position-absolute top-0 end-0 m-1" onClick={() => copy(children)}>Copy</button>
    </div>
  );
}

const GOALS = [["QUICK", "⚡ Quick (minutes)"], ["HOURS", "⏳ Few hours"], ["DAY", "☀️ Day trading"], ["WEEK", "📅 Swing (days)"], ["MONTH", "🌱 Long term"]];

export function InvestMcp() {
  const [st, setSt] = useState<St | null>(null);
  const [client, setClient] = useState<"claude" | "chatgpt" | "github">("claude");
  const [goal, setGoal] = useState("DAY");
  const [account, setAccount] = useState<"paper" | "demo">("paper");
  const [budget, setBudget] = useState(1000);
  const [risk, setRisk] = useState("balanced");
  const [shariah, setShariah] = useState(false);
  const [auto, setAuto] = useState(false);
  useEffect(() => { api("/api/invest-mcp").then((r) => setSt(r.data)).catch(() => setSt({ enabled: false })); }, []);
  const act = async (body: unknown, msg: string) => { try { const r = await api("/api/invest-mcp", { body }); setSt(r.data); toast.ok(msg); } catch (e) { toast.err((e as Error).message); } };

  const origin = location.origin, token = st?.token ?? "<YOUR_TOKEN>";
  const url = `${origin}/mcp/invest`;
  const setup = {
    claude: [`claude mcp add --transport http raistrade-invest ${url} --header "Authorization: Bearer ${token}"`,
      JSON.stringify({ mcpServers: { "raistrade-invest": { type: "http", url, headers: { Authorization: `Bearer ${token}` } } } }, null, 2)],
    chatgpt: [`${url}/${token}`],
    github: [JSON.stringify({ servers: { "raistrade-invest": { type: "http", url, headers: { Authorization: `Bearer ${token}` } } } }, null, 2),
      JSON.stringify({ mcpServers: { "raistrade-invest": { type: "http", url, headers: { Authorization: "Bearer $COPILOT_MCP_RAISTRADE_TOKEN" }, tools: ["*"] } } }, null, 2)],
  }[client];

  const prompt = `You are my investing assistant, connected to my RaisTrade app through the "raistrade-invest" MCP server.

My situation:
- Goal: ${GOALS.find((g) => g[0] === goal)![1]}
- Account: ${account === "paper" ? "moomoo PAPER account (real prices, US stocks only)" : "RaisTrade Demo (simulated market, practice money)"}
- Budget: about US$${budget.toLocaleString()}
- Risk: ${risk}
- Shariah-compliant only: ${shariah ? "yes" : "no"}

Do this:
1. Call get_overview. Tell me in 3–5 lines what is running now (sessions, robots, P/L, market open/closed).
2. Read what you need from list_assets, list_strategies, list_presets, list_library and list_bundles.
3. Run screen for my goal on account "${account}"${shariah ? " with shariah_only" : ""}. Then backtest the best 5–10 candidates (rule_id + code) to double-check them.
4. Give me a plan as a table: robot (rule name), asset, why it fits, score/verdict, win rate, return %, max drawdown %, trades per day, suggested amount. Keep total exposure within my budget and risk, diversify across assets and strategy types, and avoid more than 2 robots per asset.
5. Also say which of my CURRENT robots (if any) to pause or replace, and why.
6. List the main risks plainly (backtests aren't guarantees; simulated data looks better than real markets).
${auto
  ? `7. Then apply the plan: call the write tools with confirm:true (start_session if no session is running, add_robot for each pick, pause_robot / remove_robot for the replacements). Report exactly what was done.`
  : `7. Do NOT change anything yet. Show me the exact write calls you would make (start_session / add_robot / pause_robot / remove_robot) and wait for me to say "go" before calling them with confirm:true.`}`;

  return (
    <div>
      <h2 className="h4 fw-bold mb-1">🤖 Invest MCP</h2>
      <div className="small text-secondary mb-3">Let Claude Code, ChatGPT or GitHub Copilot read RaisTrade (assets, strategies, library, bundles, sessions), run backtests here and advise what to trade. If you allow it, they can also set up the auto-trade robots for you. Demo and moomoo Paper only. Your REAL account is never touched.</div>
      <div className="row g-3">
        <div className="col-lg-5">
          <div className="panel p-3 mb-3">
            <div className="step-title">1 · Access token</div>
            {!st ? <div className="small text-secondary">Loading…</div> : !st.enabled
              ? <><div className="small mb-2">No token yet. Create one to connect an AI assistant.</div><button className="btn btn-accent" onClick={() => act({ action: "create" }, "Token created")}>Create token</button></>
              : <>
                  {st.token ? <div className="fee-check good mb-2"><b>Copy your token now. It won't be shown again.</b><Code>{st.token}</Code></div>
                    : <div className="small mb-2">Active token ending in <b className="font-monospace">…{st.hint}</b>, created {new Date(st.created_at!).toLocaleString()}.</div>}
                  <div className="d-flex gap-2 mb-3">
                    <button className="btn btn-sm btn-outline-warning" onClick={() => confirm("Make a new token? The old one stops working immediately.") && act({ action: "create" }, "New token — update your AI clients")}>🔄 New token</button>
                    <button className="btn btn-sm btn-outline-danger" onClick={() => confirm("Revoke the token? Connected assistants lose access.") && act({ action: "revoke" }, "Token revoked")}>Revoke</button>
                  </div>
                  <label className="form-check d-flex align-items-start gap-2">
                    <input type="checkbox" className="form-check-input mt-1" checked={!!st.write} onChange={(e) => act({ action: "write", write: e.target.checked }, e.target.checked ? "Write access ON" : "Write access OFF")} />
                    <span className="small"><b>Allow the assistant to add / pause / remove robots and start/stop sessions</b><br />
                      <span className="text-secondary">Off = read and advise only. On = it still needs <code>confirm:true</code> on every change. Without it, each change only returns a preview. Every change is written to the 🧾 Activity log as <code>mcp</code>.</span></span>
                  </label>
                </>}
          </div>
          <div className="panel p-3 mb-3">
            <div className="step-title">2 · Connect your assistant</div>
            <div className="seg seg-sm d-flex mb-2">{([["claude", "Claude Code"], ["chatgpt", "ChatGPT"], ["github", "GitHub Copilot"]] as const).map(([k, l]) => <button key={k} className={`flex-fill ${client === k ? "active" : ""}`} onClick={() => setClient(k)}>{l}</button>)}</div>
            {client === "claude" && <><div className="small text-secondary mb-1">Terminal:</div><Code>{setup[0]!}</Code><div className="small text-secondary mb-1">…or add to <code>.mcp.json</code> in your project:</div><Code>{setup[1]!}</Code></>}
            {client === "chatgpt" && <><div className="small mb-1">ChatGPT → Settings → Apps &amp; Connectors → Advanced → <b>Developer mode</b> → Create connector. MCP server URL (token included, no auth):</div><Code>{setup[0]!}</Code><div className="small text-secondary">Keep this URL private. Anyone with it can use the token.</div></>}
            {client === "github" && <><div className="small text-secondary mb-1">VS Code Copilot Chat (agent mode): <code>.vscode/mcp.json</code></div><Code>{setup[0]!}</Code>
              <div className="small text-secondary mb-1">Copilot coding agent: repo Settings → Copilot → Coding agent → MCP configuration. Store the token as the environment secret <code>COPILOT_MCP_RAISTRADE_TOKEN</code>.</div><Code>{setup[1]!}</Code></>}
          </div>
        </div>
        <div className="col-lg-7">
          <div className="panel p-3">
            <div className="step-title">3 · Your prompt</div>
            <div className="row g-2 mb-2 small">
              <div className="col-6 col-md-4"><label className="text-secondary">Goal</label><select className="form-select form-select-sm" value={goal} onChange={(e) => setGoal(e.target.value)}>{GOALS.map(([k, l]) => <option key={k} value={k}>{l}</option>)}</select></div>
              <div className="col-6 col-md-4"><label className="text-secondary">Account</label><select className="form-select form-select-sm" value={account} onChange={(e) => setAccount(e.target.value as any)}><option value="paper">moomoo Paper</option><option value="demo">Demo</option></select></div>
              <div className="col-6 col-md-4"><label className="text-secondary">Budget (US$)</label><input className="form-control form-control-sm" type="number" value={budget} onChange={(e) => setBudget(Number(e.target.value))} /></div>
              <div className="col-6 col-md-4"><label className="text-secondary">Risk</label><select className="form-select form-select-sm" value={risk} onChange={(e) => setRisk(e.target.value)}><option value="careful">careful</option><option value="balanced">balanced</option><option value="bold">bold</option></select></div>
              <div className="col-12 col-md-8 d-flex flex-column justify-content-end gap-1">
                <label className="form-check mb-0"><input type="checkbox" className="form-check-input" checked={shariah} onChange={(e) => setShariah(e.target.checked)} /> Shariah-compliant only</label>
                <label className="form-check mb-0"><input type="checkbox" className="form-check-input" checked={auto} onChange={(e) => setAuto(e.target.checked)} /> Let it apply the plan without asking me first {auto && !st?.write && <span className="text-down">(turn on write access)</span>}</label>
              </div>
            </div>
            <Code>{prompt}</Code>
            <div className="small text-secondary">Tools: get_overview · list_assets · list_strategies · list_presets · list_library · list_bundles · backtest · screen · get_session{st?.write ? " · start_session · add_robot · pause_robot · remove_robot · stop_session" : " (write tools appear when write access is on)"}. Backtests run on the RaisTrade server; Paper uses the real moomoo bars your agent uploads.</div>
          </div>
        </div>
      </div>
    </div>
  );
}
