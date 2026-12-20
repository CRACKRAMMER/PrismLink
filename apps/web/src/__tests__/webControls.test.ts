import { describe, expect, it } from "vitest";
import { isChatSubmitKey, nextGroupIndex } from "../webControls";

describe("Web keyboard navigation", () => {
  it("wraps within enabled controls and handles Home and End", () => {
    expect(nextGroupIndex("ArrowLeft", 0, 4)).toBe(3);
    expect(nextGroupIndex("ArrowRight", 3, 4)).toBe(0);
    expect(nextGroupIndex("Home", 2, 4)).toBe(0);
    expect(nextGroupIndex("End", 2, 4)).toBe(3);
    expect(nextGroupIndex("ArrowLeft", 0, 1)).toBe(0);
  });

  it("leaves other keys and stale focus alone", () => {
    expect(nextGroupIndex("Tab", 1, 4)).toBeNull();
    expect(nextGroupIndex("Enter", 1, 4)).toBeNull();
    expect(nextGroupIndex("ArrowLeft", -1, 0)).toBeNull();
    expect(nextGroupIndex("End", 3, 2)).toBeNull();
  });
});

describe("Web chat draft", () => {
  it("only submits on a single Enter outside IME composition", () => {
    const enter = { key: "Enter", keyCode: 13, repeat: false, isComposing: false };
    expect(isChatSubmitKey(enter)).toBe(true);
    expect(isChatSubmitKey({ ...enter, isComposing: true })).toBe(false);
    expect(isChatSubmitKey({ ...enter, keyCode: 229 })).toBe(false);
    expect(isChatSubmitKey({ ...enter, repeat: true })).toBe(false);
    expect(isChatSubmitKey({ ...enter, key: "Escape" })).toBe(false);
  });
});
