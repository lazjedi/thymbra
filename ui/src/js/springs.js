// @ts-check
// M3 Expressive motion: springs, turned into CSS `linear()` easings
// (docs/spec/ui.md, Look). From the prototype in spikes/ui-m3/.

/**
 * The M3 Expressive springs: damping ratio and stiffness, with mass 1.
 * @type {Record<string, [number, number]>}
 */
export const SPRINGS = {
  "fast-spatial": [0.6, 800],
  "default-spatial": [0.8, 380],
  "slow-spatial": [0.8, 200],
  "fast-effects": [1, 3800],
  "default-effects": [1, 1600],
  "slow-effects": [1, 800],
};

/**
 * A spring from 0 to 1, sampled until it settles.
 * @param {number} z damping ratio
 * @param {number} k stiffness
 * @returns {{ easing: string, ms: number }} a CSS `linear()` easing and how long it lasts
 */
export function spring(z, k) {
  const w0 = Math.sqrt(k);
  /** @param {number} t */
  const x = (t) => {
    if (z < 1) {
      const wd = w0 * Math.sqrt(1 - z * z);
      return 1 - Math.exp(-z * w0 * t) * (Math.cos(wd * t) + ((z * w0) / wd) * Math.sin(wd * t));
    }
    return 1 - Math.exp(-w0 * t) * (1 + w0 * t);
  };
  // The spring has settled once it stays within 0.2 % of the end.
  let end = 0;
  for (let t = 0; t < 2; t += 1 / 500) if (Math.abs(1 - x(t)) > 0.002) end = t;
  const n = 36;
  const points = [];
  for (let i = 0; i <= n; i++) points.push(i === n ? 1 : +x((end * i) / n).toFixed(4));
  return { easing: `linear(${points.join(", ")})`, ms: Math.round(end * 1000) };
}

/**
 * Sets `--spring-<name>` and `--spring-<name>-dur` on the page. Without
 * `linear()` support, the cubic-bezier fallbacks in tokens.css stay.
 * @param {HTMLElement} root
 */
export function applySprings(root) {
  if (!CSS.supports("transition-timing-function", "linear(0, 1)")) return;
  for (const [name, [z, k]] of Object.entries(SPRINGS)) {
    const s = spring(z, k);
    root.style.setProperty(`--spring-${name}`, s.easing);
    root.style.setProperty(`--spring-${name}-dur`, `${s.ms}ms`);
  }
}
