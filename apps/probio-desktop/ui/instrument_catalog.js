/** Every instrument, by the discipline it belongs to. The menu bar in `main.rs` has the same groups and names. */
export const INSTRUMENT_GROUPS = [
  { name: 'Overview', items: [
    { kind: 'review', name: 'Design Review', tag: 'All', desc: 'Findings of every check and layout tool, most severe first', icon: '<path d="M4 3.5H12.5L16 7V16.5H4Z"/><path d="M7 11L9 13L13 8.5"/>' },
  ] },
  { name: 'Circuit Analysis', items: [
    { kind: 'bode', name: 'Frequency Response', tag: 'Bode', desc: 'Gain and phase from one point to another', icon: '<path d="M2.5 14C6 14 7.5 4.5 11.5 4.5C14.5 4.5 15.5 10.5 17.5 13"/>' },
    { kind: 'loop', name: 'Loop Gain', tag: 'PM', desc: 'Phase and gain margin of a feedback loop', icon: '<path d="M4 7H14.5A2.5 2.5 0 0117 9.5V11A2.5 2.5 0 0114.5 13.5H4"/><path d="M6.5 4.5L4 7L6.5 9.5"/>' },
    { kind: 'dcsweep', name: 'DC Sweep', tag: '.dc', desc: 'Sweep a source, resistor or temperature', icon: '<path d="M3 16V4M3 16H17"/><path d="M5 14C9 14 9 6 16 6"/>' },
    { kind: 'noise', name: 'Noise', tag: 'nV/√Hz', desc: 'Output noise and its sources', icon: '<path d="M2.5 10L4.5 7L6 13L8 5L10 15L12 6.5L14 12.5L15.5 9L17.5 10"/>' },
    { kind: 'fft', name: 'Spectrum', tag: 'FFT', desc: 'Harmonics and distortion of a signal', icon: '<path d="M3 16V12M6.5 16V5M10 16V9M13.5 16V11M17 16V14"/>' },
    { kind: 'xy', name: 'X-Y Plot', tag: 'X-Y', desc: 'One signal against another', icon: '<path d="M3 3V17H17"/><ellipse cx="10.5" cy="9.5" rx="5.5" ry="2.8" transform="rotate(-38 10.5 9.5)"/>' },
    { kind: 'eye', name: 'Eye Diagram', tag: 'Eye', desc: 'Opening and jitter of a data signal', icon: '<path d="M2 6C6 6 7 14 11 14H18M2 14C6 14 7 6 11 6H18"/>' },
  ] },
  { name: 'Power Integrity', items: [
    { kind: 'pdn', name: 'Supply Impedance', tag: 'PDN', desc: 'Impedance of a supply at a chip against its target, and the capacitors it needs', icon: '<path d="M3 14L7 11L10.5 5L14 10L17 7"/><path d="M3 8H17" stroke-dasharray="2 2" opacity="0.5"/>' },
    { kind: 'switching', name: 'Switching Loop', tag: 'nH', desc: 'Loop inductance and ringing of a regulator or half bridge', icon: '<path d="M4 6H16V14H4Z"/><path d="M7.5 3.5L10 6L7.5 8.5M12.5 11.5L10 14L12.5 16.5"/>' },
    { kind: 'rise', name: 'Power-Up', tag: 'V(t)', desc: 'Sequence, rise time and inrush current of each supply', icon: '<path d="M3 16V4M3 16H17"/><path d="M4 14.5L7.5 6H16"/><path d="M8 14.5C10 14.5 10 9.5 12 9.5H16"/>' },
    { kind: 'battery', name: 'Battery Life', tag: 'mAh', desc: 'Battery runtime over sleep, active and transmit modes', icon: '<rect x="2.5" y="6" width="13" height="8" rx="1.5"/><path d="M17.5 9V11M5.5 9V11M8.5 9V11"/>' },
  ] },
  { name: 'Thermal', items: [
    { kind: 'heat', name: 'Board Temperature', tag: '°C', desc: 'Temperature of the board and its parts, and how to reduce it', icon: '<path d="M3 12.5L10 16L17 12.5L10 9L3 12.5Z"/><path d="M7 7.5C6 6 8 5 7 3.5M10 6.5C9 5 11 4 10 2.5M13 7.5C12 6 14 5 13 3.5"/>' },
    { kind: 'soa', name: 'Component Stress', tag: 'SOA', desc: 'Electrical and thermal load of each part against its ratings', icon: '<path d="M10 3V12.5M10 12.5A2.5 2.5 0 1010 17.5A2.5 2.5 0 1010 12.5Z"/>' },
    { kind: 'bh', name: 'Magnetic Core', tag: 'mT', desc: 'Saturation, core loss and core selection of an inductor', icon: '<path d="M4 15C8 15 9 5 16 5C12 5 11 15 4 15Z"/>' },
  ] },
  { name: 'Signal Integrity', items: [
    { kind: 'signals', name: 'Signals', tag: 'Z₀', desc: 'A net or pair from pad to pad: impedance, waveform, crosstalk and eye', icon: '<path d="M2 13H6V6.5H14V13H18"/><circle cx="2.8" cy="13" r="1.3"/><circle cx="17.2" cy="13" r="1.3"/><path d="M4 17H16" stroke-dasharray="2 2" opacity="0.5"/>' },
  ] },
  { name: 'EMC', items: [
    { kind: 'emc', name: 'Radiated Emissions', tag: 'dBµV/m', desc: 'Upper bound of radiation from the board and its cables, by net', icon: '<path d="M10 9.5V17M7 17H13"/><circle cx="10" cy="7.5" r="1.6"/><path d="M6.5 11A5 5 0 016.5 4M13.5 4A5 5 0 0113.5 11M4 13A8.2 8.2 0 014 2M16 2A8.2 8.2 0 0116 13"/>' },
  ] },
  { name: 'Reliability', items: [
    { kind: 'abuse', name: 'Abuse Tests', tag: 'ESD', desc: 'Reversed supply, hot plug, short circuit and ESD', icon: '<path d="M11 2.5L4.5 11H9.5L8.5 17.5L15.5 8.5H10.5L11 2.5Z"/>' },
    { kind: 'fmea', name: 'Fault Sweep', tag: 'FMEA', desc: 'Effect of each part failing open or short', icon: '<path d="M10 3L17 16H3L10 3Z"/><path d="M10 8V11.5M10 14H10.01"/>' },
  ] },
  { name: 'Yield', items: [
    { kind: 'mc', name: 'Monte Carlo', tag: 'MC', desc: 'Effect of part tolerances on a result', icon: '<path d="M3 16C6 16 7.5 4 10 4C12.5 4 14 16 17 16"/>' },
    { kind: 'pvt', name: 'Corners', tag: 'PVT', desc: 'Fast and slow silicon, high and low supply, hot and cold', icon: '<rect x="3" y="3" width="4" height="4"/><rect x="8" y="3" width="4" height="4"/><rect x="13" y="3" width="4" height="4"/><rect x="3" y="8" width="4" height="4"/><rect x="8" y="8" width="4" height="4"/><rect x="13" y="8" width="4" height="4"/>' },
  ] },
  { name: 'Components', items: [
    { kind: 'opt', name: 'Find Values', tag: 'E24', desc: 'Standard values that meet a target', icon: '<circle cx="10" cy="10" r="6"/><circle cx="10" cy="10" r="2.2"/><path d="M10 2V4M10 16V18M2 10H4M16 10H18"/>' },
    { kind: 'swap', name: 'Substitute Part', tag: 'Alt', desc: 'Compare the board with a replacement part', icon: '<path d="M4 7H15L12 4M16 13H5L8 16"/>' },
    { kind: 'curve', name: 'Curve Tracer', tag: 'I–V', desc: 'Current against voltage for a transistor or diode', icon: '<path d="M3 16C5 9 9 7 17 6.5M3 16C5.5 11.5 9.5 10.5 17 10M3 16C6 14 10 13.5 17 13.5"/>' },
  ] },
  { name: 'Documentation', items: [
    { kind: 'given', name: 'Assumptions', tag: '.toml', desc: 'Facts entered about nets, parts and the board, saved with the project', icon: '<path d="M3.5 5.5H9M3.5 10H9M3.5 14.5H9"/><path d="M12 5.5L13.5 7L16.5 4M12 10L13.5 11.5L16.5 8.5"/><path d="M12.5 14.5H16.5"/>' },
    { kind: 'deck', name: 'Netlist', tag: '.cir', desc: 'The SPICE input of the last run', icon: '<path d="M5 4H15V16H5Z"/><path d="M7.5 8H12.5M7.5 11H12.5M7.5 14H10.5"/>' },
    { kind: 'notes', name: 'Notebook', tag: '.md', desc: 'Notes with live readings, saved with the project', icon: '<path d="M4 3.5H14.5L16.5 5.5V16.5H4V3.5Z"/><path d="M7 8.5H13M7 11.5H11"/>' },
  ] },
];

/** The sides of Signals. Other tools and the search lead to each of them by its name. */
export const ASPECTS = [
  { kind: 'line', name: 'Track Impedance', tag: 'Z₀', desc: 'Impedance of a net or pair along its route, and the width for a target' },
  { kind: 'wave', name: 'Waveform', tag: 'IBIS', desc: 'Edges at each receiver, with the driver from its IBIS file' },
  { kind: 'xtalk', name: 'Crosstalk', tag: 'mV', desc: 'Voltage coupled into a net by its neighbours, and fixes' },
  { kind: 'pair', name: 'Differential Pairs', tag: 'USB', desc: 'Impedance, skew and eye of USB, Ethernet and other pairs' },
  { kind: 'mem', name: 'Memory', tag: 'DDR', desc: 'Delays and margins of the lanes between a controller and its DDR3 or DDR4 memory' },
];

export const INSTRUMENT_CATALOG = INSTRUMENT_GROUPS.flatMap((g) => g.items);

export const instrumentName = (kind) => [...INSTRUMENT_CATALOG, ...ASPECTS].find((it) => it.kind === kind)?.name ?? kind;

/** The instrument that answers for a kind, and the side of it to open. */
export const placeOf = (kind) => (ASPECTS.some((a) => a.kind === kind) ? { kind: 'signals', aspect: kind } : { kind });
