// A newer version of the program, if the user wants to know (Settings → Program). The backend
// asks GitHub, at most once a day.
import { api } from './api';

const DAY = 24 * 60 * 60 * 1000;

class Update {
  version = $state<string | null>(null);
  /** Why the last check gave no answer ('' when it did). */
  error = $state('');

  async check() {
    try {
      this.version = await api.updateCheck();
      this.error = '';
    } catch (e) {
      this.error = String(e);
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
