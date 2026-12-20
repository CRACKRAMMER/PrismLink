import { describe, expect, it, vi } from "vitest";
import { defaultClientSettings, type ClientSettings } from "@prismlink/ui";
import { createSettingsQueue } from "../settingsQueue";

function settings(theme: string): ClientSettings {
  const result = defaultClientSettings();
  result.ui.theme = theme;
  return result;
}

describe("desktop settings persistence", () => {
  it("serializes autosaves, coalesces queued edits and exports the last snapshot", async () => {
    let release!: () => void;
    const first = new Promise<void>((resolve) => { release = resolve; });
    const write = vi.fn(async (_settings: ClientSettings) => {});
    write.mockReturnValueOnce(first);
    const queue = createSettingsQueue(write);
    const dark = settings("dark");
    const light = settings("light");
    const start = queue.save(dark);
    await Promise.resolve();
    const superseded = queue.save(settings("system"));
    const last = queue.save(light);
    const exported = queue.run(async () => write.mock.calls.at(-1)?.[0]);
    expect(write.mock.calls).toEqual([[dark]]);
    release();
    await Promise.all([start, superseded, last]);
    expect(write.mock.calls).toEqual([[dark], [light]]);
    await expect(exported).resolves.toBe(light);
  });

  it("does not surface an outdated error after a newer edit", async () => {
    let reject!: (err: Error) => void;
    const first = new Promise<void>((_, fail) => { reject = fail; });
    const write = vi.fn(async () => {}).mockReturnValueOnce(first);
    const queue = createSettingsQueue(write);
    const start = queue.save(settings("light"));
    await Promise.resolve();
    const last = queue.save(settings("dark"));
    reject(new Error("previous write failed"));
    await expect(start).resolves.toBeUndefined();
    await expect(last).resolves.toBeUndefined();
    expect(write).toHaveBeenCalledTimes(2);
  });

  it("keeps edits on the correct side of an export", async () => {
    const write = vi.fn(async (_settings: ClientSettings) => {});
    const queue = createSettingsQueue(write);
    const dark = settings("dark");
    const light = settings("light");
    const first = queue.save(dark);
    const exported = queue.run(async () => write.mock.calls.at(-1)?.[0]);
    const next = queue.save(light);
    await Promise.all([first, next]);
    await expect(exported).resolves.toBe(dark);
    expect(write.mock.calls).toEqual([[dark], [light]]);
  });

  it("propagates the latest failure and permits retrying the same settings", async () => {
    const write = vi.fn(async () => {}).mockRejectedValueOnce(new Error("storage unavailable"));
    const queue = createSettingsQueue(write);
    const next = settings("dark");
    await expect(queue.save(next)).rejects.toThrow("storage unavailable");
    await expect(queue.save(next)).resolves.toBeUndefined();
    expect(write.mock.calls).toEqual([[next], [next]]);
  });

  it("does not apply an old load over a newer edit, and recovers from a failed import", async () => {
    const write = vi.fn(async () => {});
    const queue = createSettingsQueue(write);
    const load = queue.load(async () => settings("dark"));
    const save = queue.save(settings("light"));
    await expect(load).resolves.toBeNull();
    await save;
    await expect(queue.load(async () => { throw new Error("bad file"); })).rejects.toThrow("bad file");
    const reset = settings("system");
    await expect(queue.load(async () => reset)).resolves.toBe(reset);
  });
});
