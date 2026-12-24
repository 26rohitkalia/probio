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
function bin() {
  const names = Object.keys(T);
  const h = { x_len: N, is_complex: false, traces: names.map((n, i) => ({ name: n, offset_f64: N * (i + 1), len: N })) };
  const m = new TextEncoder().encode(JSON.stringify(h));
  const st = (8 + m.length + 7) & ~7;
  const b = new ArrayBuffer(st + 8 * N * (names.length + 1));
  const u = new Uint8Array(b);
  u.set([0x50, 0x52, 0x42, 0x57]);
  new DataView(b).setUint32(4, m.length, true);
  u.set(m, 8);
  new Float64Array(b, st, N).set(X);
  names.forEach((n, i) => new Float64Array(b, st + 8 * N * (i + 1), N).set(T[n]));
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
            mcu_telemetry: [], model_notes: window.__modelNotes || [],
          };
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
        case 'search_models':
        case 'list_virtual_stimuli':
          return [];
        default:
          throw 'mock:' + c;
      }
    },
  },
};
