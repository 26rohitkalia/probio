Element.prototype.setPointerCapture = function () {};
Element.prototype.releasePointerCapture = function () {};
window.__errs = [];
try { localStorage.setItem('probio.started', '1'); } catch (_) {} // checks/start.js opens the card of the first launch itself
addEventListener('error', (e) => __errs.push(String(e.message) + ' ' + e.filename + ':' + e.lineno));
addEventListener('unhandledrejection', (e) => __errs.push('rej ' + ((e.reason && e.reason.stack) || e.reason)));
window.__calls = [];
const N = 4000,
  X = new Float64Array(N);
for (let i = 0; i < N; i++) X[i] = (i / (N - 1)) * 2e-3;
const sq = (t) => {
  const p = t % 1e-3;
  return p > 1e-4 && p < 5e-4 ? 5 : 0;
};
let g = 0;
const T = {
  vin: X.map(sq),
  vgate: X.map((t, i) => {
    g += (sq(t) - g) * (5e-7 / 1e-4);
    return g;
  }),
};
T.vout = T.vgate.map((v) => (v > 2.1 ? 0.12 : 12));
T.vdd = X.map(() => 12);
window.__signals = T; // checks may add more, with their unit in `__units`
window.__units = {};
function bin(xs = X, ys = T, live) {
  const N = xs.length;
  const names = Object.keys(ys);
  const h = { x_len: N, is_complex: false, traces: names.map((n, i) => ({ name: n, offset_f64: N * (i + 1), len: N })), live };
  const m = new TextEncoder().encode(JSON.stringify(h));
  const st = (8 + m.length + 7) & ~7;
  const b = new ArrayBuffer(st + 8 * N * (names.length + 1));
  const u = new Uint8Array(b);
  u.set([0x50, 0x52, 0x42, 0x57]);
  new DataView(b).setUint32(4, m.length, true);
  u.set(m, 8);
  new Float64Array(b, st, N).set(xs);
  names.forEach((n, i) => new Float64Array(b, st + 8 * N * (i + 1), N).set(ys[n]));
  return b;
}
/** A `PRBF` message: a header that points into the numbers after it. */
function flowReply({ numbers, ...header }) {
  const m = new TextEncoder().encode(JSON.stringify(header));
  const start = (8 + m.length + 7) & ~7;
  const b = new ArrayBuffer(start + numbers.length * 4);
  new DataView(b).setUint32(4, m.length, true);
  new Uint8Array(b).set(m, 8);
  new Float32Array(b, start).set(numbers);
  return b;
}
const E24 = [10, 11, 12, 13, 15, 16, 18, 20, 22, 24, 27, 30, 33, 36, 39, 43, 47, 51, 56, 62, 68, 75, 82, 91];
const frame = (f) => {
  const i = Math.round(f * (N - 1));
  const nv = {};
  for (const k in T) nv[k] = T[k][i];
  const on = nv.vgate > 2.1;
  const c = (r, v, a, t, p, n) => ({ reference: r, v_across: v, i_amps: a, power_w: v * a, state_tag: t, net_pos: p, net_neg: n });
  return {
    index: i,
    total_points: N,
    x_value: X[i],
    x_formatted: (X[i] * 1e3).toFixed(2) + ' ms',
    net_voltages: nv,
    components: [
      c('R1', nv.vin - nv.vgate, 1e-3, 'OK', 'vin', 'vgate'),
      c('M1', nv.vout, on ? 0.025 : 0, on ? 'ON' : 'CUTOFF', 'vout', '0'),
      c('R2', 12 - nv.vout, on ? 0.025 : 0, 'OK', 'vdd', 'vout'),
      c('C1', nv.vgate, 1e-4, 'CHRG', 'vgate', '0'),
    ],
  };
};
// Limits, kept like the real ones: in the file of a project, or for as long as a built-in circuit is open.
let limits = [];
const judge = () => limits.map((l) => {
  const [, fn, net] = /^(?:(max|min)\()?V\((\w+)\)\)?$/i.exec(l.expression) || [];
  if (l.analysis && l.analysis !== 'tran') return null;
  const base = { name: l.name, expression: l.expression, min: l.min ?? null, max: l.max ?? null, measured: null, pass: false, diagnostic: null };
  if (!T[net]) return { ...base, diagnostic: `trace \`${net}\` not found in simulation output` };
  const [lo, hi] = [Math.min(...T[net]), Math.max(...T[net])];
  const measured = { min: fn === 'max' ? hi : lo, max: fn === 'min' ? lo : hi, unit: 'Volt' };
  return { ...base, measured, pass: (l.min == null || measured.min >= l.min) && (l.max == null || measured.max <= l.max) };
});
const limitsReply = () => JSON.parse(JSON.stringify({ limits, results: judge(), file: window.__limitsFile || null, offered: (window.__offered || []).filter((o) => !limits.some((l) => l.expression === o.expression)) }));
const decades = (a, b, n = 200) => Array.from({ length: n }, (_, i) => a * (b / a) ** (i / (n - 1)));

/** What the user said, as the app fills it into the questions of the tools. */
window.__assumptions = [];
const said = (about, key) => window.__assumptions.find((r) => (r.net ?? null) === (about.net ?? null) && (r.part ?? null) === (about.part ?? null) && key in r)?.[key] ?? null;
const fillIn = (c, a) => {
  const [q, board] = [a.question, (key) => said({}, key)];
  const parts = window.__assumptions.filter((r) => r.part);
  if (c === 'run_board_heat') Object.assign(a, { airC: board('air_c') ?? 25, limitC: board('part_limit_c') ?? 125, watts: Object.fromEntries(parts.filter((r) => 'watts' in r).map((r) => [r.part, r.watts])) });
  if (c === 'judge_impedance') Object.assign(q, { targetOhm: said({ net: q.net ?? 'USB_DP' }, 'ohms'), edgeS: said({ net: q.net ?? 'USB_DP' }, 'rise_seconds') });
  if (c === 'judge_crosstalk') Object.assign(q, { limitV: said({ net: q.net ?? 'vout' }, 'may_move_volts'), edgeS: board('neighbour_rise_seconds'), swingV: board('neighbour_volts') });
  if (c === 'judge_pairs') Object.assign(q, { kind: said({ net: q.net ?? 'USB_DP' }, 'carries'), cableFile: said({ net: q.net ?? 'USB_DP' }, 'cable_file') });
  if (c === 'study_emissions') {
    const cables = parts.filter((r) => 'cable' in r);
    const signals = Object.fromEntries(window.__assumptions.filter((r) => r.net).map((r) => [r.net, Object.fromEntries([['hertz', 'hertz'], ['volts', 'volts'], ['rise_seconds', 'edgeS']].filter(([k]) => k in r).map(([k, to]) => [to, r[k]]))]).filter(([, g]) => Object.keys(g).length));
    Object.assign(q, { standard: board('emission_limit') ?? 'cispr_b', cables: cables.length ? cables.filter((r) => r.cable).map((r) => r.part) : null, signals });
  }
};

window.__TAURI__ = {
  event: { listen: async (name, fn) => {
    const all = ((window.__listening ??= {})[name] ??= new Set());
    all.add(fn);
    (window.__listeners ??= {})[name] = (e) => { for (const f of [...all]) f(e); };
    return () => all.delete(fn);
  } },
  core: {
    invoke: async (c, a = {}) => {
      fillIn(c, a);
      __calls.push([c, a]);
      switch (c) {
        case 'get_environment':
          return { engine_version: 'ngspice-47', libngspice_path: '/x' };
        case 'list_demos':
          return [
            { id: 'rc-mosfet', name: 'RC Filter + NMOS Stage' },
            { id: 'buck', name: 'Buck Converter (12 V → 5 V)' },
          ];
        case 'load_demo': {
          limits = [];
          const s = await (await fetch('doc_' + (window.__doc || 'rc') + '.json')).json();
          return {
            title: 'RC Filter + NMOS Stage',
            path: null,
            is_demo: true,
            schematic: s,
            issues: [],
            readiness: { total_sim_components: 6, mapped_components: 6, missing_required: 0, missing_optional: 0, headline: '6/6 ready' },
            default_analysis: 'tran',
            default_stop_s: 2e-3,
            default_probes: ['vgate', 'vout', 'vin'],
          };
        }
        case 'set_sense': return null;
        case 'load_mcu_firmware':
          if (a.path.includes('gone')) throw 'No such file';
          return a.path === 'probio:example'
            ? { filename: 'Example program', stored: a.path, byte_count: 0, symbol_count: 0 }
            : { filename: a.path.split('/').pop(), stored: '${KIPRJMOD}/' + a.path.split('/').pop(), byte_count: 924, symbol_count: 3 };
        case 'pick_kicad_file':
          return window.__picked ?? null;
        case 'load_project': {
          const k = a.path.split('/').pop();
          if (k === 'gone.kicad_sch') throw 'failed to read: No such file';
          const s = await (await fetch('doc_' + k.replace('.kicad_sch', '') + '.json')).json();
          if (window.parent.__mutate) s.components.find((c) => c.reference === 'R1').value = '9k9';
          return {
            title: k.replace('.kicad_sch', ''),
            path: a.path,
            is_demo: false,
            schematic: s,
            issues: [],
            readiness: null,
            default_analysis: 'tran',
            default_stop_s: 2e-3,
            default_probes: s.nets
              .filter((n) => !n.is_ground)
              .slice(0, 2)
              .map((n) => n.name),
          };
        }
        case 'run_simulation':
        case 'warm_tune_component':
          return {
            plot_name: 'tran1',
            is_complex: false,
            x_name: 'time',
            x_unit: 's',
            x_min: 0,
            x_max: 2e-3,
            point_count: N,
            elapsed_ms: 4.2,
            traces: Object.keys(T).map((n) => ({
              name: n,
              unit_symbol: __units[n] || 'V',
              is_complex: false,
              point_count: N,
              measurements: { min: Math.min(...T[n]), max: Math.max(...T[n]), vpp: (Math.max(...T[n]) - Math.min(...T[n])) * (window.__gain?.[n] ?? 1), mean: T[n].reduce((a, b) => a + b) / N, freq_hz: 1000 },
              min_formatted: '0 V',
              max_formatted: '5 V',
              rms_formatted: '2.4 V',
              vpp_formatted: n == 'vout' ? '11.9 V' : '5 V',
            })),
            fft: null,
            bode: null,
            soa: window.__soa || [],
            board: window.__board?.hash ?? null,
            lint_findings: window.__findings || [],
            verdict: window.__verdict || { level: 'clear', headline: 'No problems found', detail: '' },
            coverage: window.__coverage || [],
            supplies: (window.__supplies || []).map((s) => ({ ...s, amps: window.__loads?.[s.net] ?? null })),
            copper: window.__copper || [],
            power: window.__power || [],
            spice_deck: '* deck',
            console_log: 'ok',
            node_dc_voltages: window.__dc || { vin: 0, vgate: 0, vout: 12, vdd: 12 },
            chips: { mcus: window.__mcu ? [{ ...window.__mcu, ...(window.__watch ? { moments: window.__moments, moment_count: 73 } : {}) }] : [], devices: window.__devices || [] }, model_notes: window.__modelNotes || [], rails: window.__rails || [], has_signal: window.__hasSignal !== false, limits: judge(),
          };
        case 'step_live_chunk': {
          const { dt_s, t_start_s, report } = a.args;
          const step = X[1] - X[0];
          const first = Math.round(t_start_s / step);
          const at = Array.from({ length: Math.round(dt_s / step) + 1 }, (_, i) => first + i);
          const summary = await window.__TAURI__.core.invoke('run_simulation', {});
          if (!report) for (const k of ['fft', 'bode', 'soa', 'lint_findings', 'verdict', 'coverage', 'supplies', 'copper', 'power', 'spice_deck', 'console_log', 'node_dc_voltages']) delete summary[k];
          const ys = Object.fromEntries(Object.keys(T).map((n) => [n, at.map((i) => T[n][i % N])]));
          return bin(at.map((i) => i * step), ys, { summary, latest_frame: frame((at.at(-1) % N) / N), t_end_s: at.at(-1) * step });
        }
        case 'get_plot_raw_traces_bin':
          return bin();
        case 'sample_time_frame':
          return frame(a.frac);
        case 'step_e24_value': {
          await new Promise((r) => setTimeout(r, 8));
          const m = /^([\d.]+)([a-zµ]*)$/i.exec(a.current);
          let v = +m[1],
            d = 1;
          while (v >= 100) {
            v /= 10;
            d *= 10;
          }
          while (v < 10) {
            v *= 10;
            d /= 10;
          }
          let k = E24.findIndex((e) => Math.abs(e - v) < 0.3) + a.steps;
          while (k > 23) {
            k -= 24;
            d *= 10;
          }
          while (k < 0) {
            k += 24;
            d /= 10;
          }
          return String(+(E24[k] * d).toPrecision(3)) + m[2];
        }
        case 'explain_voltage': {
          const why = window.__why?.[a.net];
          if (!why) throw `${a.net} was not simulated`;
          return why;
        }
        case 'find_parts_that_matter':
          await new Promise((r) => setTimeout(r, 60));
          return window.__matters;
        case 'check_component_value':
          if (/^(banana|x+|abc)$/.test(a.newValue)) throw 'invalid engineering value';
          return null;
        case 'preview_kicad_diff':
          if (window.__stale) throw 'external modification detected';
          return {
            files: [
              {
                target_file: '/p/root.kicad_sch',
                diff: [
                  { kind: 'Removed', text: '(property "Value" "1k")' },
                  { kind: 'Added', text: '(property "Value" "2k")' },
                ],
              },
              { target_file: '/p/sub.kicad_sch', diff: [{ kind: 'Added', text: 'x' }] },
            ],
            shared_parts: ['R5_1', 'R5_2'],
            open_in_kicad: window.__kicadOpen ?? null,
            into_open_board: !!window.__intoOpen,
          };
        // `window.__beside` is what KiCad says, `__shown` what was asked of it.
        case 'look_at_kicad':
          return { linked: false, api_off: false, changed: false, unsaved: false, parts: [], nets: [], ...window.__beside };
        case 'show_in_kicad':
          (window.__shown ??= []).push(a);
          if (window.__kicadSays) throw window.__kicadSays;
          return a.parts.length + a.nets.length;
        case 'apply_kicad_diff': {
          const s = JSON.parse(JSON.stringify(window.__t.state.schematic));
          for (const p of a.patches) for (const c of s.components) if (c.uuid === p.symbol_uuid) c.value = p.new_value;
          return { message: 'Synced 1 KiCad sheet', schematic: s, issues: [], readiness: null };
        }
        // `window.__board` is a drawing as from the real backend, `__flow` its run: { nets, heat }.
        case 'get_board':
          return window.__board ? JSON.parse(JSON.stringify(window.__board)) : null;
        case 'get_board_flow':
          return flowReply(window.__board && window.__flow ? window.__flow(window.__board) : { hash: '', nets: [], heat: null, numbers: [] });
        case 'get_track_advice': {
          const t = window.__board.tracks[a.track];
          const same = window.__board.tracks.map((o, i) => i).filter((i) => window.__board.tracks[i].net === t.net && window.__board.tracks[i].layer === t.layer);
          return { tracks: same, sources: same.map((i) => window.__board.tracks[i].source), length_mm: 20, enough_mm: a.amps ? 0.8 : null, comfortable_c: 10, room_mm: 1.2, beside: 'R2 pin 1', clearance_mm: 0.2 };
        }
        case 'set_board_wires':
          window.__wires = a.on;
          return null;
        case 'get_wiring':
          return window.__wiring ?? null;
        case 'set_track_widths':
          if (a.hash !== window.__board.hash) throw 'The board has changed since';
          window.__widths = a.widths;
          return null;
        case 'load_chip_loads':
          return window.__chipLoads ?? [];
        case 'load_assumptions':
          return [structuredClone(window.__assumptions), window.__assumptionFaults ?? []];
        case 'set_assumption': {
          if (window.__assumptionFails) throw window.__assumptionFails;
          let row = window.__assumptions.find((r) => (r.net ?? null) === a.net && (r.part ?? null) === a.part);
          if (!row) window.__assumptions.push(row = { ...(a.net && { net: a.net }), ...(a.part && { part: a.part }) });
          for (const [k, v] of Object.entries(a.figures)) if (v === null) delete row[k]; else row[k] = v;
          window.__assumptions = window.__assumptions.filter((r) => Object.keys(r).some((k) => !['net', 'part', 'note'].includes(k)));
          return [structuredClone(window.__assumptions), []];
        }
        case 'set_chip_load':
          window.__loads = { ...window.__loads, [a.net]: a.amps };
          return [];
        case 'load_limits':
          return limitsReply();
        case 'save_limits':
          await new Promise((r) => setTimeout(r, 30));
          if (window.__limitsError) throw window.__limitsError;
          limits = a.limits;
          return limitsReply();
        case 'analysis_inputs':
          return window.__inputs || {
            sources: ['V1', 'V2'], resistors: ['R1', 'R2'], has_op_amps: true,
            loop_points: [{ component: 3, reference: 'M1', pin: '1', pin_name: 'G', net: 'vgate' }],
          };
        case 'run_loop_gain_spice': {
          const freqs_hz = decades(a.fStartHz, a.fStopHz);
          const [p1, p2, dc] = [10, 2e5, 1e4];
          return {
            freqs_hz, elapsed_ms: 9,
            mag_db: freqs_hz.map((f) => 20 * Math.log10(dc / Math.hypot(1, f / p1) / Math.hypot(1, f / p2))),
            phase_deg: freqs_hz.map((f) => -(Math.atan(f / p1) + Math.atan(f / p2)) * 180 / Math.PI),
            stability: { cutoff_minus_3db_hz: 10, gain_crossover_hz: 9.1e4, phase_margin_deg: window.__pm ?? 65.5, phase_crossover_hz: null, gain_margin_db: null },
            converter: window.__converter ?? null,
          };
        }
        case 'run_noise_spice': {
          if (a.source === 'V2') throw 'noise needs an input source to refer to';
          const freqs_hz = decades(a.fStartHz, a.fStopHz);
          const d = freqs_hz.map((f) => 4e-9 / Math.hypot(1, f / 1e4));
          return { source: a.source, freqs_hz, output_density: d, input_density: d, input_unit: 'Volt', output_total_v: 6.4e-7, input_total: 6.4e-7, elapsed_ms: 5, contributors: [{ reference: 'R1', output_v: 5.5e-7, share: 0.75 }, { reference: 'M1', output_v: 3.2e-7, share: 0.25 }] };
        }
        case 'run_dc_sweep_spice': {
          const x = Array.from({ length: a.points }, (_, i) => a.start + (a.stop - a.start) * i / (a.points - 1));
          return {
            x, x_name: a.variable.reference || 'Temperature', x_unit: { source: 'Volt', resistor: 'Ohm', temperature: 'Celsius' }[a.variable.kind], elapsed_ms: 5,
            traces: [
              ...a.nets.map((n, k) => ({ name: `V(${n})`, unit: 'Volt', values: x.map((v) => 12 / (1 + Math.exp(4 * (v - 2 - k)))) })),
              ...a.parts.map((n) => ({ name: `I(${n})`, unit: 'Ampere', values: x.map((v) => v * 1e-3) })),
            ],
          };
        }
        case 'run_bode_spice': {
          const freqs_hz = decades(a.fStartHz, a.fStopHz);
          return {
            trace_name: a.outputNet, input_ref_name: a.inputNet, freqs_hz, elapsed_ms: 5,
            mag_db: freqs_hz.map((f) => 20 - 20 * Math.log10(Math.hypot(1, f / 1e3))), phase_deg: freqs_hz.map((f) => -Math.atan(f / 1e3) * 180 / Math.PI),
            stability: { cutoff_minus_3db_hz: 1e3, gain_crossover_hz: 1e4, phase_margin_deg: 96, phase_crossover_hz: null, gain_margin_db: null },
          };
        }
        case 'run_fft_spice': {
          const freqs_hz = Array.from({ length: 1025 }, (_, i) => i * 500);
          return {
            trace_name: a.targetNet, window: a.window, elapsed_ms: 5,
            fft: {
              freqs_hz, mag_db: freqs_hz.map((f, i) => (i && f % 1000 === 0 && f <= 5000 ? -12 * f / 1000 : -90 - 5 * Math.sin(i))),
              fundamental_hz: 1000, fundamental_db: -12, harmonics_dbc: [[2, 2000, -12], [3, 3000, -24], [4, 4000, -36], [5, 5000, -48]], thd_pct: 26.1, sfdr_db: 12, snr_db: 71.2, enob: 11.5,
            },
          };
        }
        case 'run_pdn_cmd': {
          const freqs_hz = decades(a.fStartHz, a.fStopHz);
          const z_mag_ohm = freqs_hz.map((f) => 0.05 + 4 / Math.hypot(1, Math.log10(f / 1e5) * 4));
          return { rail_net: a.railNet, freqs_hz, z_mag_ohm, peak_z_ohm: 4.05, peak_freq_hz: 1e5, z_target_ohm: a.zTargetOhm, pass: a.zTargetOhm > 4.05, elapsed_ms: 5 };
        }
        case 'study_yield': {
          const { question: q } = a;
          const r1 = q.tolerances.R1 ?? 5;
          const samples = Array.from({ length: Math.round(q.runs * 0.6) }, (_, i) => 5 + 0.06 * r1 * Math.sin(i * 12.9) * Math.cos(i * 4.1));
          for (let i = 0; i < q.runs; i++) {
            window.__listeners['mc-trial-progress']?.({ payload: { sample: samples[i] ?? null, completed: i + 1, total: q.runs } });
            if (window.__slow) await new Promise((r) => setTimeout(r, window.__slow));
          }
          const free = q.low == null && q.high == null;
          const good = r1 <= 1;
          return {
            verdict: good ? 'good' : 'bad', headline: good ? 'No board fails' : 'About 1 in 34 fails',
            because: good ? 'It stays within the limits in the worst case. 90 % of the spread comes from R1.' : 'At most 1 in 21, with 95 % confidence, from runs with the parts that bring it closest to the limits. 90 % of the spread comes from R1.',
            todo: good ? '' : 'R1 at 1 % would do.', nominal: 5, limits: free ? { low: 5 - 5 * q.allowPct / 100, high: 5 + 5 * q.allowPct / 100 } : { low: q.low, high: q.high },
            mean: 5, sigma: 0.03 * r1, worst: [5 - 0.12 * r1, 5 + 0.12 * r1], odds: { likely: good ? 0 : 0.029, low: 0, high: good ? 0 : 0.047, is_searched: true },
            blame: [{ reference: 'R1', tolerance: r1 / 100, share: 0.9, swing: 0.24 * r1 }, { reference: 'R2', tolerance: (q.tolerances.R2 ?? 1) / 100, share: 0.1, swing: -0.1 }, { reference: 'C1', tolerance: 0.1, share: 0, swing: 0 }],
            explained: 0.99, fixes: good ? [] : [{ text: 'R1 at 1 %', parts: [['R1', 0.01]], fails: 0, sigma: 0.03, verdict: 'good' }], idle: ['C1'],
            samples, runs: q.runs + 3, unsolved: 0, net: q.net, measure: q.measure, waves_x: X, waves: samples.slice(0, 20).map((s) => T.vout.map((v) => v * s / 5)),
            assumed: ['R2'], notes: ['Resistors, capacitors and inductors vary, independently of each other. Chips, diodes, transistors and supplies are not varied.'],
          };
        }
        case 'run_pvt_suite': {
          const corners = ['FF', 'TT', 'SS'].flatMap((process, p) => [90, 100, 110].flatMap((supply_v, s) => [-40, 25, 125].map((temp_c, t) => ({ process, supply_v, temp_c, metric: 5 + (p - 1) * 0.3 + (s - 1) * 0.5 + (t - 1) * 0.1, pass: s !== 0 || p !== 0, is_worst: p + s + t === 0 }))));
          for (const payload of corners) window.__listeners['pvt-corner-progress']?.({ payload });
          return { target_trace: a.targetNet, metric_label: `V(${a.targetNet}) ${a.metric.toUpperCase()}`, spec_tol_pct: a.specTolPct, corners, spice_runs_executed: 27, elapsed_ms: 90, worker_pool_size: 4 };
        }
        case 'run_fmea_spice': {
          const row = (component_id, reference, fault, faulted_metric, delta_pct, severity, converged = true) => ({ component_id, reference, fault, nominal_metric: 11.9, faulted_metric, delta_pct, severity, converged });
          const id = (r) => window.__t.state.schematic.components.find((c) => c.reference === r).id;
          return { target_trace: a.targetNet, metric_label: `V(${a.targetNet}) VPP`, rows: [row(id('R1'), 'R1', 'OPEN', 0, 100, 'CRITICAL'), row(id('R1'), 'R1', 'SHORT', 0, 100, 'CRITICAL', false), row(id('M1'), 'M1', 'OPEN', 9.9, 16.8, 'MAJOR'), row(id('M1'), 'M1', 'SHORT', 11.8, 0.8, 'MINOR')], spice_runs_executed: 5, elapsed_ms: 40, worker_pool_size: 4 };
        }
        case 'find_values': {
          const does = (v, pass) => a.goals.map((g) => ({ name: g.name, expression: g.expression, measured: { min: v, max: v, unit: 'Volt' }, min: g.min, max: g.max, pass, diagnostic: null }));
          const one = (changes, v, watts, off = 0.01) => ({ changes, results: does(v, !window.__missed), meets: !window.__missed, off, watts });
          return {
            now: { changes: [], results: does(6.1, false), meets: false, off: 0.8, watts: 0.012 }, runs: 60,
            choices: window.__missed ? [one([{ part: a.parts[0], value: '100' }], 2, 0.02, 0.4)]
              : [one([{ part: a.parts[0], value: '1.2k' }], 3.35, 0.02, 0.015), one([{ part: 'R1', value: '10k' }, { part: 'R2', value: '4.7k' }], 3.3, 0.001, 0.001)],
          };
        }
        case 'load_battery':
          return window.__battery || { battery: null, modes: [] };
        case 'run_battery_life': {
          window.__battery = a;
          const amps = a.modes.map((m) => 0.005 + m.loads.reduce((s, l) => s + l.amps, 0));
          const charge = a.modes.reduce((s, m, i) => s + m.seconds * amps[i], 0);
          const mean = charge / a.modes.reduce((s, m) => s + m.seconds, 0);
          return {
            net: a.battery.net ?? 'vdd', inputs: window.__batteryInputs || ['vdd'], volts: 3.7, amps: mean, hours: a.battery.amp_hours / mean, regulators: [['U1', 0.005], ['U2', null]],
            modes: a.modes.map((m, i) => ({ name: m.name, seconds: m.seconds, amps: amps[i], share: m.seconds * amps[i] / charge, unknown: m.loads.length ? [] : ['U3'] })),
          };
        }
        case 'run_power_up': {
          const up = (net, from, part, volts, tau, peak_amps = null) => ({ net, from, part, volts, ready_s: a.stopS > 5 * tau ? 2.3 * tau : null, over: 0, peak_amps, ys: X.map((_, i) => volts * (1 - Math.exp(-(i / X.length) * a.stopS / tau))) });
          return { x: X.map((_, i) => (i / X.length) * a.stopS), supplies: [up('vdd', 'source', 'V1', 12, 3e-4, 0.4), up('+3V3', 'regulator', 'U1', 3.3, 9e-4)], chips: [{ part: 'U3', nets: ['vdd', '+3V3'], apart_s: 1.4e-3 }] };
        }
        case 'run_board_heat': {
          if (window.__heatFails) throw window.__heatFails;
          const [report, fixes] = window.__heat(a);
          window.__listeners['board-heat']?.({ payload: report });
          window.__listeners['board-heat-time']?.({ payload: window.__heatTime?.(a.pulse) ?? null });
          await new Promise((r) => setTimeout(r, 60));
          return fixes;
        }
        case 'supply_loads':
          return window.__loads || [];
        case 'run_supply_impedance': {
          if (window.__supplyFails) throw window.__supplyFails;
          const [report, fixes] = window.__supply(a);
          window.__listeners['supply-impedance']?.({ payload: report });
          await new Promise((r) => setTimeout(r, 60));
          return fixes;
        }
        case 'study_emissions':
          if (window.__emissionFails) throw window.__emissionFails;
          return window.__emission(a.question);
        case 'finding_standings':
          return a.findings.map((f) => {
            const known = (window.__accepted ??= []).find((x) => x.finding.source === f.source && x.finding.headline === f.headline);
            return known ? { reason: known.reason, changed: known.finding.because !== f.because } : null;
          });
        case 'accept_finding':
          window.__accepted = (window.__accepted ??= []).filter((x) => x.finding.headline !== a.finding.headline);
          if (a.reason) window.__accepted.push(structuredClone(a));
          return null;
        case 'stop_tool':
          window.__stopped = (window.__stopped || 0) + 1;
          return null;
        case 'write_distance_rules':
          return '1 rule written to t.kicad_dru. KiCad applies it after the board is opened again';
        case 'review_layout':
          return window.__review(a.area, a.tried);
        case 'judge_pairs':
          if (window.__pairsFail) throw window.__pairsFail;
          return window.__pairs(a.question);
        case 'fix_effects':
          return window.__effects?.(a.proposal) ?? { verdict: 'clear', headline: 'No side effects found', effects: [], checked: ['Clearance'], not_checked: [] };
        case 'judge_crosstalk':
          if (window.__crosstalkFails) throw window.__crosstalkFails;
          return window.__crosstalk(a.question);
        case 'judge_impedance':
          if (window.__impedanceFails) throw window.__impedanceFails;
          return window.__impedance(a.question);
        case 'switching_stages':
          return window.__stages || [];
        case 'run_switching_loop': {
          if (window.__loopFails) throw window.__loopFails;
          const [report, fixes] = window.__loop(a);
          window.__listeners['switching-loop']?.({ payload: report });
          await new Promise((r) => setTimeout(r, 60));
          return fixes;
        }
        case 'run_abuse':
          return [
            { test: 'reversed', net: 'vdd', outcome: 'hurt', headline: 'vdd backwards', details: [['M1', 'gets −11.2 V on vdd'], [null, 'The supply gives up to 9 A, so a fuse would blow']] },
            { test: 'plugged_in', net: 'vdd', outcome: 'fine', headline: 'vdd plugged in while on', details: [[null, 'vdd rings up to 14.1 V']] },
            { test: 'shorted', net: '+3V3', outcome: 'fine', headline: '+3V3 shorted to ground', details: [[null, 'The other supplies stay up'], ['U1', 'has no current limit in this simulation. Check the datasheet for internal protection']] },
            { test: 'static', net: 'vin', outcome: 'unknown', headline: 'Static on vin: no solution', details: [] },
          ];
        case 'run_electro_thermal_cmd':
          return { reference: a.reference, package: '0603', t_ambient_c: a.tAmbientC, settled_c: a.tAmbientC + 30, limit_c: 150, time_s: X, elapsed_ms: 4, trajectory: { tj_c: X.map((t) => a.tAmbientC + 30 * (1 - Math.exp(-t / 5e-4))), peak_tj_c: a.tAmbientC + 29.5, thermal_runaway: false } };
        case 'list_curve_tracer_devices':
          return [{ model_name: '2N7002', label: '2N7002 (M1 · in schematic)', from_schematic: true }, { model_name: 'BC547B', label: 'BC547B (NPN 45 V)', from_schematic: false }];
        case 'run_curve_tracer_spice': {
          const x_v = Array.from({ length: 61 }, (_, i) => a.vMax * i / 60);
          return { model_name: a.modelName, device_kind: 'N-MOSFET', x_label: 'Vds (V)', y_label: '|Id| (mA)', elapsed_ms: 4, curves: [2.2, 2.8, 3.5].map((g) => ({ step_label: `Vgs = ${g} V`, x_v, y_ma: x_v.map((v) => 40 * g * Math.tanh(v)) })) };
        }
        case 'judge_inductor':
          if (window.__inductorFails) throw window.__inductorFails;
          return window.__inductor(a.question);
        case 'design_block_libraries':
          return window.__libraries || { known: [], new: '/home/u/Documents/KiCad/Probio.kicad_blocks' };
        case 'save_design_block':
          if (window.__blocks?.includes(a.name) && !a.replace) return null;
          window.__blocks = [...(window.__blocks || []), a.name];
          return { folder: `${a.library}/${a.name}.kicad_block`, limits: 1, left_behind: window.__leftBehind || [] };
        case 'try_substitute': {
          const { volts } = a.substitute;
          const load = (most) => ({ volts: 11.9, amps: 0.02, watts: 0.1, most_volts: most, most_amps: null, most_watts: null });
          const over = volts < 11.9;
          return {
            changes: { broke: false, limits: [], voltages: over ? [] : [{ what: 'vout', before: '0 V to 11.9 V', after: '0 V to 11.7 V' }], currents: [], gone_findings: [], new_findings: over ? [{ reference: 'C1', severity: 'ERROR', headline: '119% of its voltage limit', fix: 'Use a part for more volts' }] : [] },
            before: load(50), after: load(volts ?? null), stand_in: null, failed: null,
          };
        }
        case 'set_mcu_watch':
          window.__watch = a.watch;
          return null;
        case 'share_result':
          return '/p/result.html';
        case 'read_lab_notebook':
          return { written: true, content: '# Notes\n\npeaks at {{vout.max}}, not {{nothing.max}}\n', backing_path: '/p/probio-notes.md' };
        case 'write_lab_notebook':
          return 'Saved /p/probio-notes.md';
        case 'set_virtual_stimulus':
          window.__stimuli = [...(window.__stimuli || []).filter((s) => s.id !== a.entry.id), a.entry];
          return window.__stimuli;
        case 'remove_virtual_stimulus':
          window.__stimuli = (window.__stimuli || []).filter((s) => s.id !== a.id);
          return window.__stimuli;
        case 'judge_waveform':
          if (!window.__waveform) throw 'CLK connects no two chips';
          return window.__waveform(a.question);
        case 'judge_memory':
          if (!window.__memory) throw 'CLK belongs to no memory';
          return window.__memory(a.question);
        case 'pick_ibis_file':
          return window.__ibisFile ?? null;
        case 'pick_cable_file':
          return window.__cableFile ?? null;
        case 'pick_spice_lib_file':
          return '/p/parts.lib';
        case 'import_vendor_library':
          if (window.__libraryError) throw window.__libraryError;
          return window.__library;
        case 'check_library_part':
          return window.__partCheck[a.name];
        case 'apply_component_spice_mapping':
          window.__mapping = a;
          return null;
        case 'search_models':
        case 'list_virtual_stimuli':
          return [];
        default:
          throw 'mock:' + c;
      }
    },
  },
};
