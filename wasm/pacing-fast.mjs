// Optimized pacing for the esp32sim worker copy: larger run quanta cut the
// WASM call-boundary and outbox-drain cost. Guest semantics are unchanged: a
// slice is still bounded by the wall-clock target and by pending device work.
export function createPacing() {
  let interactiveUntil = -Infinity;
  let cyclesPerMs = 16_000;
  const MAX_SLICE = 8_000_000;
  return {
    input(now) { interactiveUntil = now + 250; },
    turnMs(now) { return now < interactiveUntil ? 20 : 60; },
    sliceCycles(remaining, wallBudgetMs, now) {
      if (now >= interactiveUntil) return Math.max(1, Math.floor(Math.min(remaining, MAX_SLICE)));
      return Math.max(1, Math.floor(Math.min(remaining, MAX_SLICE,
        cyclesPerMs * Math.max(0.1, Math.min(4, wallBudgetMs)))));
    },
    observe(cycles, elapsedMs) {
      if (cycles <= 0 || elapsedMs <= 0) return;
      const measured = cycles / elapsedMs;
      cyclesPerMs = Math.min(measured, cyclesPerMs * 1.25);
    },
  };
}
