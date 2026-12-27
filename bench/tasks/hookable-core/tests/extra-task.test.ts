import { describe, expect, it } from "vitest";
import { HookableCore } from "../src/index.ts";

describe("HookableCore", () => {
  it("calls the hooks in order, each after the one before, with the arguments", async () => {
    const core = new HookableCore<any>();
    const seen: unknown[] = [];
    core.hook("x", async (...args: unknown[]) => {
      await new Promise((resolve) => setTimeout(resolve, 20));
      seen.push(["slow", ...args]);
    });
    core.hook("x", (...args: unknown[]) => void seen.push(["fast", ...args]));
    await core.callHook("x", 1, 2);
    expect(seen).toEqual([["slow", 1, 2], ["fast", 1, 2]]);
  });

  it("answers nothing when no hook waits for anything", () => {
    const core = new HookableCore<any>();
    expect(core.callHook("none")).toBeUndefined();
    core.hook("x", () => {});
    expect(core.callHook("x")).toBeUndefined();
  });

  it("takes a hook off again", () => {
    const core = new HookableCore<any>();
    let calls = 0;
    const one = () => void calls++;
    const off = core.hook("x", one);
    off();
    core.callHook("x");
    core.hook("x", one);
    core.removeHook("x", one);
    core.callHook("x");
    expect(calls).toBe(0);
  });
});
