import { createSubscriber } from 'svelte/reactivity';

const tick = createSubscriber((update) => {
  const timer = setInterval(update, 15_000);
  return () => clearInterval(timer);
});

/** Unix seconds; whatever reads it while drawing is drawn again as time passes. */
export const nowSec = () => (tick(), Date.now() / 1000);
