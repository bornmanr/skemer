import type { IconName } from "./icons";
import type { PackageHit } from "./types";

export type CategoryId =
  | "featured"
  | "all"
  | "browsers"
  | "games"
  | "tools"
  | "media"
  | "development"
  | "graphics"
  | "internet"
  | "system"
  | "installed";

export interface BrowseCategory {
  id: CategoryId;
  label: string;
  blurb: string;
  icon: IconName;
  /** Search terms merged together for this category. Empty means list everything. */
  keywords: string[];
  installedOnly?: boolean;
}

export const FEATURED_PACKAGES = [
  "firefox",
  "steam",
  "gimp",
  "vlc",
  "git",
  "code",
];

export const CATEGORIES: BrowseCategory[] = [
  {
    id: "featured",
    label: "Featured",
    blurb: "Hand-picked packages to get started",
    icon: "featured",
    keywords: [],
  },
  {
    id: "all",
    label: "All",
    blurb: "Everything in the enabled repositories",
    icon: "all",
    keywords: [],
  },
  {
    id: "browsers",
    label: "Browsers",
    blurb: "Web browsers and related helpers",
    icon: "browser",
    keywords: ["browser", "firefox", "chromium"],
  },
  {
    id: "games",
    label: "Games",
    blurb: "Game clients, emulators and tools",
    icon: "games",
    keywords: ["game", "steam", "lutris", "emulator", "retroarch", "wine"],
  },
  {
    id: "tools",
    label: "Tools",
    blurb: "Utilities, editors and system helpers",
    icon: "tools",
    keywords: [
      "utility",
      "tool",
      "terminal",
      "text editor",
      "file manager",
      "monitor",
      "archive",
    ],
  },
  {
    id: "media",
    label: "Media",
    blurb: "Video, audio and image players",
    icon: "media",
    keywords: [
      "media player",
      "video player",
      "music player",
      "audio",
      "video",
      "player",
      "vlc",
    ],
  },
  {
    id: "development",
    label: "Development",
    blurb: "Compilers, editors, git and runtimes",
    icon: "dev",
    keywords: [
      "development",
      "developer",
      "compiler",
      "debugger",
      "version control",
      "editor",
      "python",
      "nodejs",
      "git",
    ],
  },
  {
    id: "graphics",
    label: "Graphics",
    blurb: "Image editing, drawing and 3D",
    icon: "graphics",
    keywords: [
      "graphics",
      "image editor",
      "image manipulation",
      "photo",
      "drawing",
      "3d",
      "gimp",
      "inkscape",
      "blender",
    ],
  },
  {
    id: "internet",
    label: "Internet",
    blurb: "Networking, chat, mail and VPN",
    icon: "internet",
    keywords: [
      "internet",
      "network",
      "web browser",
      "ftp",
      "mail",
      "email",
      "chat",
      "vpn",
    ],
  },
  {
    id: "system",
    label: "System",
    blurb: "Kernel, drivers, shells and firmware",
    icon: "system",
    keywords: ["system", "kernel", "driver", "filesystem", "shell", "firmware"],
  },
  {
    id: "installed",
    label: "Installed",
    blurb: "Packages already on this system",
    icon: "installed",
    keywords: [],
    installedOnly: true,
  },
];

export function categoryById(id: CategoryId): BrowseCategory {
  return CATEGORIES.find((category) => category.id === id) ?? CATEGORIES[0];
}

/** Categories shown on the Featured landing grid. */
export const LANDING_CATEGORY_IDS: CategoryId[] = [
  "browsers",
  "games",
  "tools",
  "media",
  "development",
  "graphics",
  "internet",
  "system",
];

/** Merge per-keyword result lists, keeping the first hit for each package name. */
export function mergePackageHits(
  groups: PackageHit[][],
  limit = 50,
): PackageHit[] {
  const merged: PackageHit[] = [];
  const seen = new Set<string>();
  for (const group of groups) {
    for (const hit of group) {
      if (seen.has(hit.name)) continue;
      seen.add(hit.name);
      merged.push(hit);
      if (merged.length >= limit) return merged;
    }
  }
  return merged;
}

/** Pick featured packages in the configured order, ignoring misses. */
export function pickFeaturedHits(
  groups: PackageHit[][],
  names: string[] = FEATURED_PACKAGES,
): PackageHit[] {
  const byName = new Map<string, PackageHit>();
  for (const group of groups) {
    for (const hit of group) {
      if (!byName.has(hit.name)) byName.set(hit.name, hit);
    }
  }
  return names
    .map((name) => byName.get(name))
    .filter((hit): hit is PackageHit => hit !== undefined);
}
