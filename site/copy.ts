// Copy for the Tilde landing page.

export const GITHUB = "https://github.com/tailaiying32/tilde";

// The newest release's files, under the names without a version that the
// release scripts upload beside the versioned ones.
const LATEST = `${GITHUB}/releases/latest/download`;
export const DOWNLOADS = {
  mac: { label: "Download for macOS", href: `${LATEST}/Tilde_aarch64.dmg` },
  windows: { label: "Download for Windows", href: `${LATEST}/Tilde_x64-setup.exe` },
};

export const header = {
  opener: "Tilde is a lightweight, thoughtfully\u00A0designed home for your coding agents.",
  github: "GitHub",
};
