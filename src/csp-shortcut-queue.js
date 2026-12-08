// Collect keyboard repeats while a fresh CSP sample or a color write is pending.
export function createCspShortcutQueue({ canStart, refresh, apply, now = () => performance.now() }) {
  const interval = 30;
  const expiry = 550;
  let pending = null;
  let running = false;
  let timer = null;
  let revision = 0;
  let currentTarget = null;

  function schedule() {
    if (pending && !running && timer === null) timer = setTimeout(run, interval);
  }

  async function run() {
    timer = null;
    const readiness = canStart();
    if (now() - pending.started > expiry || readiness === null) {
      pending = null;
      return;
    }
    if (!readiness) {
      schedule();
      return;
    }
    const batch = pending;
    pending = null;
    running = true;
    const request = revision;
    try {
      const sample = await refresh(batch.target);
      if (sample && request === revision) apply(batch, sample);
    } finally {
      running = false;
      schedule();
    }
  }

  return {
    push(action, target) {
      if (currentTarget !== target) {
        revision++;
        currentTarget = target;
        pending = null;
      }
      pending ??= { target, actions: [], started: now() };
      if (pending.actions.length < 32) pending.actions.push(action);
      schedule();
    },
    clear() {
      revision++;
      pending = null;
      currentTarget = null;
      clearTimeout(timer);
      timer = null;
    },
    get active() { return running || pending !== null; },
  };
}
