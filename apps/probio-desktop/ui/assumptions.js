/**
 * What the user knows about nets, parts and the board that no KiCad file says. It is kept in `probio.toml`
 * beside the project, and every tool uses it, so a rise time that was told once counts everywhere.
 */

import { parseEngNumber } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

export const PAIR_KINDS = [
  ['usb_high', 'USB high speed'], ['usb_full', 'USB full speed'], ['ethernet_1000', 'Ethernet 1 Gbit/s'], ['ethernet_100', 'Ethernet 100 Mbit/s'], ['can', 'CAN'], ['lvds', 'LVDS, 400 Mbit/s'],
  ['usb_super', 'USB SuperSpeed, 5 Gbit/s'], ['pcie', 'PCI Express, 5 GT/s'], ['sata', 'SATA, 6 Gbit/s'], ['hdmi', 'HDMI, 3.4 Gbit/s'], ['display_port', 'DisplayPort, 5.4 Gbit/s'], ['mipi', 'MIPI CSI or DSI, 2.5 Gbit/s'],
];
export const EMISSION_LIMITS = [['cispr_b', 'CISPR 32 B, homes'], ['cispr_a', 'CISPR 32 A, industry'], ['fcc_b', 'FCC B, homes'], ['fcc_a', 'FCC A, industry']];

/** Every figure by its key in the file: what it is of, its unit or choices, the instruments that use it, and what counts without it. */
export const MEMORY_KINDS = [['ddr3', 'DDR3'], ['ddr3l', 'DDR3L'], ['ddr4', 'DDR4'], ['other', 'Another, delays only']];
const RATES = [800, 1066, 1333, 1600, 1866, 2133, 2400, 2666].map((r) => [r, `${r} MT/s`]);
const ODT_OHMS = [34, 40, 48, 60, 80, 120, 240].map((r) => [r, `${r} Ω`]);

export const FIGURES = {
  hertz: { of: 'net', name: 'Frequency', unit: 'Hz', used: ['emc', 'wave'] },
  volts: { of: 'net', name: 'Swing', unit: 'V', used: ['emc', 'xtalk', 'wave'] },
  rise_seconds: { of: 'net', name: 'Rise time', unit: 's', used: ['line', 'xtalk', 'emc', 'wave'] },
  ohms: { of: 'net', name: 'Impedance it should have', unit: 'Ω', used: ['line'] },
  may_move_volts: { of: 'net', name: 'May be moved by', unit: 'V', used: ['xtalk'] },
  peak_volts: { of: 'net', name: 'Highest voltage to ground', unit: 'V', least: -Infinity, used: ['review'] },
  carries: { of: 'net', name: 'Carries', choices: PAIR_KINDS, used: ['pair'] },
  cable_file: { of: 'net', name: 'Cable at its far end', file: 'pickCableFile', used: ['pair'] },
  driven_by: { of: 'net', name: 'Driven by', words: true, used: ['wave'] },
  driver_model: { of: 'net', name: 'Model of its driver', words: true, used: ['wave', 'mem'] },
  ibis_file: { of: 'part', name: 'IBIS file', file: 'pickIbisFile', used: ['wave', 'mem'] },
  memory_kind: { of: 'part', name: 'Kind of memory', choices: MEMORY_KINDS, used: ['mem'] },
  memory_rate: { of: 'part', name: 'Rate of the memory', choices: RATES, used: ['mem'] },
  odt_ohms: { of: 'part', name: 'Termination in the memory', choices: ODT_OHMS, used: ['mem'] },
  strobe_error_seconds: { of: 'part', name: 'Timing error between strobe and data', unit: 's', used: ['mem'] },
  watts: { of: 'part', name: 'Heat', unit: 'W', least: 0, used: ['heat'] },
  cable: { of: 'part', name: 'Has a cable', choices: [[true, 'Yes'], [false, 'No']], used: ['emc'] },
  isolates: { of: 'part', name: 'Isolates its two sides', choices: [[true, 'Yes'], [false, 'No']], used: ['review'] },
  air_c: { of: 'board', name: 'Air around the board', unit: '°C', least: -60, usual: 25, used: ['heat'] },
  part_limit_c: { of: 'board', name: 'Parts may reach', unit: '°C', usual: 125, used: ['heat'] },
  neighbour_volts: { of: 'board', name: 'Swing of other nets', unit: 'V', usual: 3.3, used: ['xtalk'] },
  neighbour_rise_seconds: { of: 'board', name: 'Rise time of other nets', unit: 's', usual: 1e-9, used: ['xtalk'] },
  isolation_creepage_mm: { of: 'board', name: 'Creepage across isolation', unit: 'mm', used: ['review'] },
  isolation_clearance_mm: { of: 'board', name: 'Clearance across isolation', unit: 'mm', used: ['review'] },
  working_creepage_mm: { of: 'board', name: 'Creepage within a circuit', unit: 'mm', used: ['review'] },
  working_clearance_mm: { of: 'board', name: 'Clearance within a circuit', unit: 'mm', used: ['review'] },
  working_from_volts: { of: 'board', name: 'Distances apply from', unit: 'V', usual: 60, used: ['review'] },
  groove_mm: { of: 'board', name: 'Narrowest slot that counts', unit: 'mm', usual: 1, used: ['review'] },
  emission_limit: { of: 'board', name: 'Limits for emissions', choices: EMISSION_LIMITS, usual: 'cispr_b', used: ['emc'] },
};

export const sayFigure = (key, v) => (['°C', 'mm'].includes(FIGURES[key].unit) ? `${+v.toFixed(FIGURES[key].unit === 'mm' ? 3 : 1)} ${FIGURES[key].unit}` : formatEngUnit(v, FIGURES[key].unit, 3));

/** What was typed: null if nothing, undefined if it makes no sense. */
export function readFigure(key, text) {
  if (!text.trim()) return null;
  const v = parseEngNumber(text.replace(/\s*(Ω|ohms?)\s*$/i, ''), NaN);
  const { least } = FIGURES[key];
  return Number.isFinite(v) && (least == null ? v > 0 : v >= least) ? v : undefined;
}

const isAbout = (row, { net = null, part = null }) => (row.net ?? null) === net && (row.part ?? null) === (net ? row.part ?? null : part);

export function createAssumptions(invoke, failed) {
  let [rows, faults] = [[], []];
  const take = ([all, wrong]) => { rows = all; faults = wrong; };
  return {
    load: () => invoke('load_assumptions').then(take).catch(failed),
    /** `about` is `{ net }`, `{ part }` or `{}` for the board. */
    get: (about, key) => rows.find((r) => isAbout(r, about) && key in r)?.[key] ?? null,
    rows: () => rows,
    faults: () => faults,
    /** Say figures by key, and forget those that are null. */
    async say(about, figures) {
      try {
        take(await invoke('set_assumption', { net: about.net ?? null, part: about.part ?? null, figures }));
      } catch (err) {
        failed(err);
      }
    },
  };
}
