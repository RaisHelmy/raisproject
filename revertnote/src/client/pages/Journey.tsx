import { useEffect } from 'react';
import { Link } from 'react-router';
import { Lamp } from '../components/Lamp';
import { DAYS, pad2, WEEK_THEMES, WEEK_WORDS } from '../content/days';
import { completedWeeks, keepsakes, LAMP_STAGE_NAMES, lampStage, nextLampStep, useJourney } from '../lib/journey';
import '../styles/book.css';
import '../styles/journey.css';

export function Journey() {
  const { facts, error } = useJourney();

  useEffect(() => {
    document.title = 'My journey — Welcome Home';
  }, []);

  if (error) return <JourneyShell><p>Your journey could not be loaded. Please refresh.</p></JourneyShell>;
  if (!facts) return <JourneyShell><p className="jy-loading">Lighting the lamps…</p></JourneyShell>;

  const lit = facts.lit.size;
  const stage = lampStage(lit);
  const toNext = nextLampStep(lit);
  const weeks = completedWeeks((n) => facts.lit.has(n));
  const items = keepsakes(facts);
  const earned = items.filter((k) => k.earned).length;
  // The first day not yet lit, so the path can show where to go next.
  const nextDay = DAYS.find((d) => !facts.lit.has(d.n))?.n;

  return (
    <JourneyShell>
      <section className="jy-hero">
        <div className={`jy-lamp stage-${stage}`} aria-hidden="true">
          <Lamp variant="welcome" />
        </div>
        <div>
          <p className="bk-eyebrow">{LAMP_STAGE_NAMES[stage]}</p>
          <h1>{lit === 0 ? 'Your lamp is waiting' : `${lit} of 40 days lit`}</h1>
          <p className="jy-lede">
            {lit === 40
              ? 'You walked all forty days. Your certificate is ready.'
              : toNext > 0 && lit > 0
                ? `${toNext} more ${toNext === 1 ? 'day' : 'days'} and your lamp grows brighter. There is no rush — nothing here expires.`
                : 'Write or draw on any day to light your first lamp. Go at your own pace.'}
          </p>
          {lit === 40 && (
            <Link className="jy-cta" to="/certificate">
              View my certificate
            </Link>
          )}
        </div>
      </section>

      <section className="bk-card" aria-labelledby="pathTitle">
        <h2 id="pathTitle">The path</h2>
        <p className="jy-note">Each lamp is a day you showed up. Tap one to open it.</p>
        {[1, 2, 3, 4, 5, 6].map((w) => (
          <div className={'jy-week' + (weeks.has(w) ? ' done' : '')} key={w}>
            <p className="jy-week-name">
              Week {WEEK_WORDS[w]} · {WEEK_THEMES[w]}
              {weeks.has(w) && <span className="jy-week-done">Complete</span>}
            </p>
            <ol className="jy-lamps">
              {DAYS.filter((d) => d.w === w).map((d) => (
                <li key={d.n}>
                  <Link
                    to={`/journal?day=${d.n}`}
                    className={'jy-dot' + (facts.lit.has(d.n) ? ' on' : '') + (d.n === nextDay ? ' next' : '')}
                    title={`Day ${d.n}: ${d.t}`}
                    aria-label={`Day ${d.n}, ${d.t}${facts.lit.has(d.n) ? ', lit' : ''}`}
                  >
                    {pad2(d.n)}
                  </Link>
                </li>
              ))}
            </ol>
          </div>
        ))}
      </section>

      <section className="bk-card" aria-labelledby="keepTitle">
        <h2 id="keepTitle">Keepsakes</h2>
        <p className="jy-note">
          {earned} of {items.length} collected. Keepsakes are yours to keep — they never fade.
        </p>
        <ul className="jy-keeps">
          {items.map((k) => (
            <li key={k.id} className={k.earned ? 'earned' : ''}>
              <span className="jy-keep-mark" aria-hidden="true">
                {k.earned ? '✦' : '·'}
              </span>
              <b>{k.name}</b>
              <small>{k.earned ? 'Collected' : k.hint}</small>
            </li>
          ))}
        </ul>
        <p className="jy-note">
          Practise the steps in the <Link to="/guides">prayer guide</Link> and tick them off there.
        </p>
      </section>
    </JourneyShell>
  );
}

function JourneyShell({ children }: { children: React.ReactNode }) {
  return (
    <div className="bk-page">
      <header className="bk-top">
        <Link to="/journal">← Back to journal</Link>
      </header>
      <main className="bk-main">{children}</main>
    </div>
  );
}
