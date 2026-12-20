import type { ClientSettings } from "@prismlink/ui";

// Only one settings operation may run at a time. Frequent edits (e.g. dragging
// a slider) can replace queued autosaves because each edit is a full snapshot.
export function createSettingsQueue(write: (settings: ClientSettings) => Promise<unknown>) {
  let tail = Promise.resolve();
  let edit = 0;
  let batch = { latest: 0 };

  function enqueue<T>(operation: () => Promise<T>): Promise<T> {
    const result = tail.then(operation);
    tail = result.then(() => {}, () => {});
    return result;
  }

  function run<T>(operation: () => Promise<T>): Promise<T> {
    // An export must see all edits made before it, even if another edit follows.
    batch = { latest: 0 };
    return enqueue(operation);
  }

  function save(settings: ClientSettings): Promise<void> {
    const revision = ++edit;
    const current = batch;
    current.latest = revision;
    return enqueue(async () => {
      if (revision !== current.latest) return;
      try {
        await write(settings);
      } catch (err) {
        if (revision === edit) throw err;
      }
    });
  }

  function load(read: () => Promise<ClientSettings>): Promise<ClientSettings | null> {
    const revision = edit;
    return run(async () => {
      const settings = await read();
      // Never replace a newer edit with an earlier asynchronous load.
      return revision === edit ? settings : null;
    });
  }

  return { save, load, run };
}
