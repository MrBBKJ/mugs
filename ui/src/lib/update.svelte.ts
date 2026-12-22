// A newer version of the program, if the user wants to know (Settings → Program). The backend
// asks GitHub, at most once a day.
import { api } from './api';

const DAY = 24 * 60 * 60 * 1000;

class Update {
  version = $state<string | null>(null);
  /** Why the last check gave no answer ('' when it did). */
  error = $state('');

  /** Only the last check started counts (one from before the user turned checks off must not show a version). */
  #seq = 0;

  async check() {
    const n = ++this.#seq;
    try {
      const v = await api.updateCheck();
      if (n !== this.#seq) return;
      this.version = v;
      this.error = '';
    } catch (e) {
      if (n === this.#seq) this.error = String(e);
    }
  }

  /** Checks now and every day until the returned function is called. */
  watch() {
    this.check();
    const timer = setInterval(() => this.check(), DAY);
    return () => clearInterval(timer);
  }
}
export const update = new Update();
