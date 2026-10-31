import { useEffect, useState } from 'react';
import type { EntryMeta, PracticeKey, Story } from '../../shared/schemas';
import { DAYS } from '../content/days';
import { api } from './api';

/*
 * Gentle progress: everything here only ever grows. Nothing resets, expires or counts a missed day.
 */

export type LitDay = Pick<EntryMeta, 'text' | 'hasSketch'>;

export const isLitEntry = (e: LitDay | undefined) => !!e && (e.text.trim().length > 0 || e.hasSketch);

/** Days needed for each brightness of the header lamp. */
const LAMP_STEPS = [1, 7, 14, 21, 30, 40];
export const LAMP_STAGE_NAMES = ['Unlit', 'A first spark', 'A steady flame', 'Glowing', 'Bright', 'Radiant', 'Full light'];

/** 0 (unlit) to 6 (all 40 days). */
export function lampStage(litCount: number) {
  return LAMP_STEPS.filter((s) => litCount >= s).length;
}

/** Days still to light before the lamp grows again, or 0 once it is full. */
export function nextLampStep(litCount: number) {
  const next = LAMP_STEPS.find((s) => litCount < s);
  return next ? next - litCount : 0;
}

export function completedWeeks(isLit: (n: number) => boolean) {
  const done = new Set<number>();
  for (let w = 1; w <= 6; w++) if (DAYS.filter((d) => d.w === w).every((d) => isLit(d.n))) done.add(w);
  return done;
}

/** One line of encouragement for the end of each week. */
export const WEEK_BLESSINGS: Record<number, string> = {
  1: 'You took your first steps. Every journey home begins exactly like this.',
  2: 'You are building real roots — knowledge that will hold you steady.',
  3: 'You turned inward and listened. Your heart is learning its new language.',
  4: 'You brought your faith into everyday life, one honest day at a time.',
  5: 'You stayed steady through the hard parts. That is what strength looks like.',
  6: 'Forty days. You walked the whole way. Welcome home.',
};

export interface Keepsake {
  id: string;
  name: string;
  hint: string;
  earned: boolean;
}

export interface JourneyFacts {
  lit: Set<number>;
  drew: boolean;
  storyWritten: boolean;
  practised: Set<string>;
}

export function keepsakes({ lit, drew, storyWritten, practised }: JourneyFacts): Keepsake[] {
  const weeks = completedWeeks((n) => lit.has(n));
  return [
    { id: 'first-light', name: 'First light', hint: 'Write or draw on any day', earned: lit.size >= 1 },
    { id: 'first-drawing', name: 'First drawing', hint: 'Draw on any day', earned: drew },
    { id: 'story', name: 'My Shahadah story', hint: 'Begin your Shahadah story', earned: storyWritten },
    { id: 'wudu', name: 'Learned wudu', hint: 'Mark wudu as practised in the guide', earned: practised.has('wudu') },
    { id: 'salah', name: 'First prayers', hint: 'Mark salah as practised in the guide', earned: practised.has('salah') },
    { id: 'ghusl', name: 'Learned ghusl', hint: 'Mark ghusl as practised in the guide', earned: practised.has('ghusl') },
    { id: 'week-1', name: 'First week', hint: 'Light every day of week one', earned: weeks.has(1) },
    { id: 'halfway', name: 'Halfway home', hint: 'Light 20 days', earned: lit.size >= 20 },
    { id: 'home', name: 'Welcome home', hint: 'Light all 40 days', earned: lit.size >= 40 },
  ];
}

export function storyHasWords(story: Story) {
  return (
    Object.values(story.fields).some((v) => !!v?.trim()) ||
    story.growthPlan.some((v) => v.trim()) ||
    story.ramadanGoals.some((v) => v.trim())
  );
}

/** Loads everything the journey page and certificate need. */
export function useJourney() {
  const [facts, setFacts] = useState<JourneyFacts | null>(null);
  const [error, setError] = useState(false);
  useEffect(() => {
    Promise.all([
      api<{ entries: EntryMeta[] }>('/me/entries'),
      api<{ story: Story }>('/me/story'),
      api<{ practised: string[] }>('/me/practice'),
    ])
      .then(([{ entries }, { story }, { practised }]) =>
        setFacts({
          lit: new Set(entries.filter(isLitEntry).map((e) => e.day)),
          drew: entries.some((e) => e.hasSketch),
          storyWritten: storyHasWords(story),
          practised: new Set(practised),
        }),
      )
      .catch(() => setError(true));
  }, []);
  return { facts, error };
}

export async function setPractised(key: PracticeKey, done: boolean) {
  await api(`/me/practice/${key}`, { method: 'PUT', json: { done } });
}
