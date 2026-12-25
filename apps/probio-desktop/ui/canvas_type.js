/** Canvas text uses the same families as tokens.css, at two sizes. */
const MONO = '"SF Mono", "JetBrains Mono", ui-monospace, Menlo, monospace';
const UI = '-apple-system, BlinkMacSystemFont, "Inter", "SF Pro Text", "Segoe UI", sans-serif';

export const FONT_MONO = `500 10px ${MONO}`;
export const FONT_MONO_STRONG = `600 10px ${MONO}`;
export const FONT_MONO_BODY = `400 11px ${MONO}`;
export const FONT_MONO_LG = `600 11px ${MONO}`;
export const FONT_UI = `500 10px ${UI}`;
export const FONT_UI_BODY = `500 11px ${UI}`;
export const FONT_UI_LG = `600 11px ${UI}`;

const widths = new Map();
/** Text width, remembered: labels are measured on every zoom frame. */
export function textWidth(ctx, font, text) {
  const key = `${font}|${text}`;
  let w = widths.get(key);
  if (w == null) {
    if (widths.size > 8000) widths.clear();
    ctx.font = font;
    w = ctx.measureText(text).width;
    widths.set(key, w);
  }
  return w;
}

/** The body font for names (`ui`) or values (`mono`), at another size. Widths scale with it. */
export const sizedFont = (family, px) => (family === 'ui' ? `500 ${px}px ${UI}` : `400 ${px}px ${MONO}`);
export const BODY_PX = 11;

/** Text without KiCad's marks for overbars, subscripts and the characters it can't store. */
export const plainText = (text) => String(text)
  .replace(/\{slash\}/g, '/').replace(/\{space\}/g, ' ').replace(/\{(?:dblquote|quote)\}/g, '"').replace(/\{colon\}/g, ':')
  .replace(/[~^_]\{([^}]*)\}/g, '$1');
