/** What the simulation assumes about a circuit: its supplies and whether anything drives it. Pure functions. */
import { isUnnamedNet } from './interaction.js';

/** Below this a supply net counts as having no voltage. */
const DEAD_V = 0.01;

/** One row per supply net, unpowered ones first: `{ net, volts, from, dead }`. */
export function supplyRows(rails, dcVoltages) {
  return (rails || [])
    .map((r) => {
      const volts = dcVoltages?.[r.net] ?? r.volts;
      return { ...r, volts, dead: r.from === 'unknown' && !(Math.abs(volts) > DEAD_V) };
    })
    .sort((a, b) => b.dead - a.dead || a.net.localeCompare(b.net, undefined, { numeric: true }));
}

/** Nets a signal could be fed into, best guess first: named like an input, or on a connector. */
export function signalInputs(schematic, rails) {
  const supply = new Set((rails || []).map((r) => r.net));
  const connectors = new Set(schematic.components.filter((c) => /connector|conn_|jack/i.test(c.lib_id) || /^(J|P|CN|CON|X)\d/i.test(c.reference)).map((c) => c.id));
  const onConnector = new Set(schematic.pins.filter((p) => connectors.has(p.component)).map((p) => p.net));
  const score = (n) => (/(^|[^a-z])(v?in(put)?|sig(nal)?|audio|clk|rx)([^a-z]|$)/i.test(n.name) ? 4 : 0) + (onConnector.has(n.id) ? 2 : 0) + (isUnnamedNet(n.name) ? 0 : 1);
  return schematic.nets
    .filter((n) => !n.is_ground && !supply.has(n.name))
    .map((n) => ({ name: n.name, score: score(n) }))
    .sort((a, b) => b.score - a.score || a.name.localeCompare(b.name, undefined, { numeric: true }))
    .map((n) => n.name);
}
