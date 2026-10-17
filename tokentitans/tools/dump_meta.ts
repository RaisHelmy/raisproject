// Dumps the deployed RaisTrade library metadata so the Go port shares the exact same catalogue.
// Run from raisproject/raistrade: bun ../tokentitans/tools/dump_meta.ts > ../tokentitans/library/meta.json
import { TEMPLATES } from "../../raistrade/src/shared/strategies";
import { PRESETS, GOALS, CATALOG, LIBRARY } from "../../raistrade/src/shared/library";
import { UNIVERSE } from "../../raistrade/src/shared/market";
const out = {
  templates: TEMPLATES.map(({ prepare, ...t }) => t),
  presets: PRESETS, goals: GOALS,
  universe: UNIVERSE.map((u) => ({ code: u.code, name: u.name, cls: u.cls, lot: u.lot, decimals: u.decimals, board: u.board ?? "" })),
  check: { catalogSize: CATALOG.size, library: LIBRARY.map((r) => r.id), sample: [0, 1, 777, 12345, 99999, 500000, CATALOG.size - 1].map((i) => CATALOG.at(i)) },
};
console.log(JSON.stringify(out));
