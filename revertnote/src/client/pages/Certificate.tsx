import { useEffect } from 'react';
import { Link } from 'react-router';
import logo from '../assets/hcf-logo-white.png';
import { Lamp } from '../components/Lamp';
import { BOOK_TITLE, PUBLISHER } from '../content/book';
import { useAuth } from '../lib/auth';
import { useJourney } from '../lib/journey';
import '../styles/book.css';
import '../styles/journey.css';

export function Certificate() {
  const { user } = useAuth();
  const { facts, error } = useJourney();

  useEffect(() => {
    document.title = 'Certificate — Welcome Home';
  }, []);

  const name = user?.displayName.trim() || user?.username || '';
  const lit = facts?.lit.size ?? 0;

  return (
    <div className="bk-page">
      <header className="bk-top cert-chrome">
        <Link to="/journey">← My journey</Link>
        {lit === 40 && (
          <button type="button" className="jy-cta" onClick={() => window.print()}>
            Print or save as PDF
          </button>
        )}
      </header>
      <main className="bk-main">
        {error && <p>Your journey could not be loaded. Please refresh.</p>}
        {facts && lit < 40 && (
          <section className="bk-card">
            <h2>Almost there</h2>
            <p className="jy-note">
              Your certificate appears once all 40 days are lit. You have lit {lit} so far — keep going at your own
              pace.
            </p>
          </section>
        )}
        {facts && lit === 40 && (
          <article className="cert">
            <img className="cert-logo" src={logo} alt={PUBLISHER} width={110} height={66} />
            <div className="cert-lamp" aria-hidden="true">
              <Lamp variant="welcome" />
            </div>
            <p className="cert-eyebrow">Certificate of completion</p>
            <p className="cert-this">This celebrates</p>
            <h1 className="cert-name">{name}</h1>
            <p className="cert-body">
              who walked all forty days of <em>{BOOK_TITLE}</em>, writing and reflecting through six weeks of their
              new journey with Allah.
            </p>
            <p className="cert-dua">May Allah keep your heart firm and your lamp ever bright.</p>
            <p className="cert-foot">
              {new Intl.DateTimeFormat(undefined, { dateStyle: 'long' }).format(new Date())} · {PUBLISHER}
            </p>
          </article>
        )}
      </main>
    </div>
  );
}
