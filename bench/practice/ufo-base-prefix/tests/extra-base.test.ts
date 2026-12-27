import { describe, expect, it } from "vitest";
import { withBase } from "../src";

describe("a query right after the base", () => {
  it("is under the base", () => {
    expect(withBase("/admin?x", "/admin")).toBe("/admin?x");
  });
});
