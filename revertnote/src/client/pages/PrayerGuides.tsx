import { useEffect, useState } from 'react';
import { Link } from 'react-router';
import { Icon } from '../components/Icon';

const img = (name: string) => new URL(`../assets/guides/${name}.webp`, import.meta.url).href;

interface Step {
  title: string;
  note: string;
  image?: string;
}

interface Guide {
  id: 'wudu' | 'salah' | 'ghusl';
  name: string;
  meaning: string;
  intro: string;
  steps: Step[];
}

const GUIDES: Guide[] = [
  {
    id: 'wudu',
    name: 'Wudu',
    meaning: 'Ablution',
    intro: 'Wudu is the washing you do before prayer. Use clean water and go in this order.',
    steps: [
      { title: 'Intention & Bismillah', note: 'Make the intention in your heart to perform wudu, then say "Bismillah".' },
      { title: 'Wash your hands', note: 'Wash both hands up to the wrists, three times, starting with the right.', image: img('wudu-2') },
      { title: 'Rinse your mouth', note: 'Take water into your mouth, swirl it and spit it out, three times.', image: img('wudu-3') },
      { title: 'Rinse your nose', note: 'Gently sniff water into your nose and blow it out, three times.', image: img('wudu-4') },
      { title: 'Wash your face', note: 'Wash the whole face, from hairline to chin and ear to ear, three times.', image: img('wudu-5') },
      { title: 'Wash your arms', note: 'Wash each arm up to and including the elbow, right first, three times.', image: img('wudu-6') },
      { title: 'Wipe your head', note: 'With wet hands, wipe over your head from front to back and back again, once.', image: img('wudu-7') },
      { title: 'Wipe your ears', note: 'Wipe inside the ears with your index fingers and behind them with your thumbs, once.', image: img('wudu-8') },
      { title: 'Wash your feet', note: 'Wash each foot up to and including the ankle, right first, three times.', image: img('wudu-9') },
    ],
  },
  {
    id: 'salah',
    name: 'Salah',
    meaning: 'Prayer',
    intro: 'Before you begin: be in wudu, dressed modestly, at the right time, and facing the qiblah.',
    steps: [
      { title: 'Opening takbir', note: 'Raise your hands to your ears and say "Allahu Akbar" to begin the prayer.', image: img('salah-1') },
      { title: 'Stand and recite', note: 'Place your right hand over your left on your chest and recite Al-Fatihah, then a short surah.', image: img('salah-2') },
      { title: "Bow (ruku')", note: 'Say "Allahu Akbar" and bow with your back straight and hands on your knees.', image: img('salah-3') },
      { title: 'Rise from bowing', note: 'Stand up straight again, saying "Sami\'Allahu liman hamidah".', image: img('salah-4') },
      { title: 'Prostrate (sujud)', note: 'Say "Allahu Akbar" and go down, forehead, nose, palms, knees and toes on the ground.', image: img('salah-5') },
      { title: 'Sit briefly', note: 'Sit up calmly between the two prostrations.', image: img('salah-6') },
      { title: 'Prostrate again', note: 'Go down into a second prostration, then rise. This completes one rak\'ah.', image: img('salah-7') },
      { title: 'Sit for tashahhud', note: 'After every second rak\'ah and at the end, sit and recite the tashahhud.', image: img('salah-8') },
      { title: 'End with salam', note: 'Turn your head to the right, then to the left, saying "Assalamu alaikum wa rahmatullah".', image: img('salah-9') },
    ],
  },
  {
    id: 'ghusl',
    name: 'Ghusl',
    meaning: 'Ritual bath',
    intro: 'Ghusl is the full-body wash that removes major ritual impurity.',
    steps: [
      { title: 'Make the intention', note: 'Intend in your heart to perform ghusl to purify yourself.', image: img('ghusl-1') },
      { title: 'Say Bismillah', note: 'Begin in the name of Allah.', image: img('ghusl-2') },
      { title: 'Wash your hands', note: 'Wash both hands up to the wrists, three times.', image: img('ghusl-3') },
      { title: 'Clean private parts', note: 'Wash away any impurity from the private parts, then perform wudu.', image: img('ghusl-4') },
      { title: 'Wash your head', note: 'Pour water over your head three times, making sure it reaches the scalp and hair roots.', image: img('ghusl-5') },
      { title: 'Wash the right side', note: 'Pour water over the right side of your body.', image: img('ghusl-6') },
      { title: 'Wash the left side', note: 'Pour water over the left side, making sure no part of the body stays dry.', image: img('ghusl-7') },
      { title: 'Complete', note: 'Once water has reached the whole body, your ghusl is complete.', image: img('ghusl-8') },
    ],
  },
];

export function PrayerGuides() {
  const [active, setActive] = useState<Guide['id']>('wudu');
  const guide = GUIDES.find((g) => g.id === active)!;

  useEffect(() => {
    document.title = 'Prayer guides — Welcome Home';
  }, []);

  return (
    <div className="guides">
      <header className="guides-top">
        <Link to="/journal" className="guides-back">
          <Icon name="prev" />
          <span>Back to journal</span>
        </Link>
      </header>

      <div className="guides-wrap">
        <p className="guides-eyebrow">Essential worship</p>
        <h1 className="guides-title">Prayer guides</h1>

        <div className="guides-tabs" role="tablist" aria-label="Choose a guide">
          {GUIDES.map((g) => (
            <button
              key={g.id}
              role="tab"
              aria-selected={g.id === active}
              className={g.id === active ? 'on' : ''}
              onClick={() => {
                setActive(g.id);
                window.scrollTo({ top: 0 });
              }}
            >
              <strong>{g.name}</strong>
              <span>{g.meaning}</span>
            </button>
          ))}
        </div>

        <p className="guides-intro">{guide.intro}</p>

        <ol className="guide-steps" key={guide.id}>
          {guide.steps.map((s, i) => (
            <li className="guide-step" key={s.title}>
              {s.image && (
                <div className="guide-img">
                  <img src={s.image} alt={s.title} loading="lazy" decoding="async" />
                </div>
              )}
              <div className="guide-text">
                <span className="guide-num">Step {i + 1}</span>
                <h2>{s.title}</h2>
                <p>{s.note}</p>
              </div>
            </li>
          ))}
        </ol>

        <p className="guides-foot">
          Illustrations from <em>The Concept of Worship in Islam</em>. Learn alongside a qualified teacher whenever you
          can.
        </p>
      </div>
    </div>
  );
}
