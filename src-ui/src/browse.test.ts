import { describe, expect, it } from "vitest";
import {
  CATEGORIES,
  FEATURED_PACKAGES,
  LANDING_CATEGORY_IDS,
  categoryById,
  mergePackageHits,
  pickFeaturedHits,
} from "./browse";
import type { PackageHit } from "./types";

function hit(name: string, summary = ""): PackageHit {
  return {
    name,
    repo: "extra",
    version: "1.0-1",
    installed_version: null,
    download_bytes: 1024,
    installed_bytes: 2048,
    summary,
    groups: [],
  };
}

describe("browse categories", () => {
  it("has unique ids and valid landing categories", () => {
    const ids = CATEGORIES.map((category) => category.id);
    expect(new Set(ids).size).toBe(ids.length);
    expect(ids).toContain("featured");
    expect(ids).toContain("installed");
    for (const id of LANDING_CATEGORY_IDS) {
      expect(ids).toContain(id);
    }
  });

  it("falls back to featured for unknown ids", () => {
    expect(categoryById("missing" as never).id).toBe("featured");
  });

  it("covers common desktop categories", () => {
    for (const id of [
      "browsers",
      "games",
      "tools",
      "media",
      "development",
      "graphics",
      "internet",
      "system",
    ] as const) {
      expect(categoryById(id).keywords.length).toBeGreaterThan(0);
    }
    expect(categoryById("installed").installedOnly).toBe(true);
  });
});

describe("mergePackageHits", () => {
  it("keeps the first hit for each package and preserves order", () => {
    const merged = mergePackageHits([
      [hit("firefox"), hit("epiphany")],
      [hit("firefox", "duplicate"), hit("chromium")],
    ]);
    expect(merged.map((item) => item.name)).toEqual([
      "firefox",
      "epiphany",
      "chromium",
    ]);
  });

  it("respects the result limit", () => {
    const groups = [Array.from({ length: 10 }, (_, index) => hit(`pkg${index}`))];
    expect(mergePackageHits(groups, 4).map((item) => item.name)).toEqual([
      "pkg0",
      "pkg1",
      "pkg2",
      "pkg3",
    ]);
  });
});

describe("pickFeaturedHits", () => {
  it("returns featured packages in configured order and drops misses", () => {
    const groups = [
      [hit("vlc")],
      [hit("firefox")],
      [hit("unrelated")],
      [hit("code")],
    ];
    expect(
      pickFeaturedHits(groups, ["firefox", "code", "vlc", "missing"]).map(
        (item) => item.name,
      ),
    ).toEqual(["firefox", "code", "vlc"]);
    expect(FEATURED_PACKAGES).toContain("steam");
  });
});
