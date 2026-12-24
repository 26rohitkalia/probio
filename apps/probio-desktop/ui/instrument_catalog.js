/** Every instrument, in launcher order. The menu bar in `main.rs` uses the same names. */
export const INSTRUMENT_CATALOG = [
  { kind: 'bode', name: 'Frequency Response', tag: 'Bode', desc: 'Gain and phase from one point to another', icon: '<path d="M2.5 14C6 14 7.5 4.5 11.5 4.5C14.5 4.5 15.5 10.5 17.5 13"/>' },
  { kind: 'loop', name: 'Loop Gain', tag: 'PM', desc: 'Is the feedback stable? Phase and gain margin', icon: '<path d="M4 7H14.5A2.5 2.5 0 0117 9.5V11A2.5 2.5 0 0114.5 13.5H4"/><path d="M6.5 4.5L4 7L6.5 9.5"/>' },
  { kind: 'noise', name: 'Noise', tag: 'nV/√Hz', desc: 'Noise at an output and the parts that cause it', icon: '<path d="M2.5 10L4.5 7L6 13L8 5L10 15L12 6.5L14 12.5L15.5 9L17.5 10"/>' },
  { kind: 'dcsweep', name: 'DC Sweep', tag: '.dc', desc: 'Sweep a source, resistor or temperature', icon: '<path d="M3 16V4M3 16H17"/><path d="M5 14C9 14 9 6 16 6"/>' },
  { kind: 'fft', name: 'Spectrum', tag: 'FFT', desc: 'Harmonics and distortion of a signal', icon: '<path d="M3 16V12M6.5 16V5M10 16V9M13.5 16V11M17 16V14"/>' },
  { kind: 'xy', name: 'X-Y Plot', tag: 'X-Y', desc: 'One signal against another', icon: '<path d="M3 3V17H17"/><ellipse cx="10.5" cy="9.5" rx="5.5" ry="2.8" transform="rotate(-38 10.5 9.5)"/>' },
  { kind: 'eye', name: 'Eye Diagram', tag: 'Eye', desc: 'How clearly a data signal can be read', icon: '<path d="M2 6C6 6 7 14 11 14H18M2 14C6 14 7 6 11 6H18"/>' },
  { kind: 'capture', name: 'Scope Capture', tag: 'CSV', desc: 'What a real oscilloscope saved, over the simulated signal', icon: '<path d="M2.5 13C5 13 5.5 6 8.5 6S12 13 14.5 13S17 10 17.5 9"/><path d="M2.5 11C5 11 6 4 9 4S12.5 11 15 11" stroke-dasharray="2 2"/>' },
  { kind: 'pdn', name: 'Supply Impedance', tag: 'PDN', desc: 'How stiff a supply rail is at each frequency', icon: '<path d="M3 14L7 11L10.5 5L14 10L17 7"/><path d="M3 8H17" stroke-dasharray="2 2" opacity="0.5"/>' },
  { kind: 'rise', name: 'Power-Up', tag: 'V(t)', desc: 'When each supply comes up, in which order, and the current it takes', icon: '<path d="M3 16V4M3 16H17"/><path d="M4 14.5L7.5 6H16"/><path d="M8 14.5C10 14.5 10 9.5 12 9.5H16"/>' },
  { kind: 'battery', name: 'Battery Life', tag: 'mAh', desc: 'How long a battery lasts through sleep, work and radio bursts', icon: '<rect x="2.5" y="6" width="13" height="8" rx="1.5"/><path d="M17.5 9V11M5.5 9V11M8.5 9V11"/>' },
  { kind: 'mc', name: 'Monte Carlo', tag: 'MC', desc: 'What part tolerances do to a result', icon: '<path d="M3 16C6 16 7.5 4 10 4C12.5 4 14 16 17 16"/>' },
  { kind: 'pvt', name: 'Corners', tag: 'PVT', desc: 'Fast and slow silicon, high and low supply, hot and cold', icon: '<rect x="3" y="3" width="4" height="4"/><rect x="8" y="3" width="4" height="4"/><rect x="13" y="3" width="4" height="4"/><rect x="3" y="8" width="4" height="4"/><rect x="8" y="8" width="4" height="4"/><rect x="13" y="8" width="4" height="4"/>' },
  { kind: 'fmea', name: 'Fault Sweep', tag: 'FMEA', desc: 'What happens when each part fails open or short', icon: '<path d="M10 3L17 16H3L10 3Z"/><path d="M10 8V11.5M10 14H10.01"/>' },
  { kind: 'abuse', name: 'Abuse Tests', tag: 'ESD', desc: 'Reversed supply, plugged in live, shorts and static', icon: '<path d="M11 2.5L4.5 11H9.5L8.5 17.5L15.5 8.5H10.5L11 2.5Z"/>' },
  { kind: 'bringup', name: 'Bring-Up', tag: 'Steps', desc: 'First power on the real board: what to measure, where, and what to expect', icon: '<path d="M3 5L4.5 6.5L7 3.5M3 11L4.5 12.5L7 9.5M10 5H17M10 11H17M10 16H17M3.5 16H6.5"/>' },
  { kind: 'soa', name: 'Stress & Heat', tag: 'SOA', desc: 'How hard each part is driven, and how hot it gets', icon: '<path d="M10 3V12.5M10 12.5A2.5 2.5 0 1010 17.5A2.5 2.5 0 1010 12.5Z"/>' },
  { kind: 'curve', name: 'Curve Tracer', tag: 'I–V', desc: 'Current against voltage for a transistor or diode', icon: '<path d="M3 16C5 9 9 7 17 6.5M3 16C5.5 11.5 9.5 10.5 17 10M3 16C6 14 10 13.5 17 13.5"/>' },
  { kind: 'opt', name: 'Find Values', tag: 'E24', desc: 'Standard values that make the circuit do what you want', icon: '<circle cx="10" cy="10" r="6"/><circle cx="10" cy="10" r="2.2"/><path d="M10 2V4M10 16V18M2 10H4M16 10H18"/>' },
  { kind: 'swap', name: 'Substitute Part', tag: 'Alt', desc: 'Whether another part can take the place of one', icon: '<path d="M4 7H15L12 4M16 13H5L8 16"/>' },
  { kind: 'bh', name: 'Magnetic Core', tag: 'B–H', desc: 'Hysteresis and loss of an inductor core', icon: '<path d="M4 15C8 15 9 5 16 5C12 5 11 15 4 15Z"/>' },
  { kind: 'deck', name: 'Netlist', tag: '.cir', desc: 'What the simulator was given', icon: '<path d="M5 4H15V16H5Z"/><path d="M7.5 8H12.5M7.5 11H12.5M7.5 14H10.5"/>' },
  { kind: 'notes', name: 'Notebook', tag: '.md', desc: 'Notes with live readings, saved with the project', icon: '<path d="M4 3.5H14.5L16.5 5.5V16.5H4V3.5Z"/><path d="M7 8.5H13M7 11.5H11"/>' },
];

export const instrumentName = (kind) => INSTRUMENT_CATALOG.find((it) => it.kind === kind)?.name ?? kind;
