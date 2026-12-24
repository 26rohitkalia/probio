Element.prototype.setPointerCapture = function () {};
Element.prototype.releasePointerCapture = function () {};
window.__errs = [];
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
const limitsReply = () => JSON.parse(JSON.stringify({ limits, results: judge(), file: window.__limitsFile || null }));
const decades = (a, b, n = 200) => Array.from({ length: n }, (_, i) => a * (b / a) ** (i / (n - 1)));

window.__TAURI__ = {
  event: { listen: async () => () => {} },
  core: {
    invoke: async (c, a) => {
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
              unit_symbol: 'V',
              is_complex: false,
              point_count: N,
              measurements: { min: Math.min(...T[n]), max: Math.max(...T[n]), mean: T[n].reduce((a, b) => a + b) / N, freq_hz: 1000 },
              min_formatted: '0 V',
              max_formatted: '5 V',
              rms_formatted: '2.4 V',
              vpp_formatted: n == 'vout' ? '11.9 V' : '5 V',
            })),
            fft: null,
            bode: null,
            soa: [],
            lint_findings: [],
            spice_deck: '* deck',
            console_log: 'ok',
            node_dc_voltages: { vin: 0, vgate: 0, vout: 12, vdd: 12 },
            mcu_telemetry: [], model_notes: window.__modelNotes || [], limits: judge(),
          };
        case 'step_live_chunk': {
          const { dt_s, t_start_s, report } = a.args;
          const step = X[1] - X[0];
          const first = Math.round(t_start_s / step);
          const at = Array.from({ length: Math.round(dt_s / step) + 1 }, (_, i) => first + i);
          const summary = await window.__TAURI__.core.invoke('run_simulation', {});
          if (!report) for (const k of ['fft', 'bode', 'soa', 'lint_findings', 'spice_deck', 'console_log', 'node_dc_voltages']) delete summary[k];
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
        case 'check_component_value':
          if (/^(banana|x+)$/.test(a.newValue)) throw 'invalid engineering value';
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
          };
        case 'apply_kicad_diff': {
          const s = JSON.parse(JSON.stringify(window.__t.state.schematic));
          for (const p of a.patches) for (const c of s.components) if (c.uuid === p.symbol_uuid) c.value = p.new_value;
          return { message: 'Synced 1 KiCad sheet', schematic: s, issues: [], readiness: null };
        }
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
        case 'search_models':
        case 'list_virtual_stimuli':
          return [];
        default:
          throw 'mock:' + c;
      }
    },
  },
};
