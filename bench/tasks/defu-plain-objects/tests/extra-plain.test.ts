import { describe, expect, it } from "vitest";
import { defu } from "../src/defu";

describe("what is not a plain object", () => {
  it("is taken whole", () => {
    class Point {
      constructor(public x: number) {}
    }
    const mine = new Point(1);
    const date = new Date("2020-01-01");
    const map = new Map([["a", 1]]);
    const result = defu(
      { point: mine, date, map },
      { point: new Point(2), date: new Date("2021-01-01"), map: new Map([["b", 2]]) },
    ) as any;
    expect(result.point).toBe(mine);
    expect(result.date).toBe(date);
    expect(result.map).toBe(map);
  });

  it("is ignored as the defaults", () => {
    class Defaults {
      b = 2;
    }
    expect(defu({ a: 1 }, new Defaults() as any)).toEqual({ a: 1 });
  });

  it("while plain objects are still merged", () => {
    const bare = Object.assign(Object.create(null), { a: 1 });
    expect(defu({ o: bare }, { o: { b: 2 } })).toEqual({ o: { a: 1, b: 2 } });
    expect(defu({ o: { a: 1 } }, { o: { b: 2 } })).toEqual({ o: { a: 1, b: 2 } });
  });
});
