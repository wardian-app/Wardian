const releasePlatformMatrix = [
  { os: "windows-latest", name: "windows" },
  {
    os: "macos-latest",
    arch: "aarch64",
    name: "macos-arm64",
    macos: true,
    args: "--target aarch64-apple-darwin",
    "rust-target": "aarch64-apple-darwin",
  },
  {
    os: "macos-latest",
    arch: "x86_64",
    name: "macos-x64",
    macos: true,
    args: "--target x86_64-apple-darwin",
    "rust-target": "x86_64-apple-darwin",
  },
  { os: "ubuntu-22.04", name: "linux" },
];

/**
 * Returns the build matrix for one release run. macOS is required unless a
 * maintainer deliberately skips it, for example while notarization is
 * unavailable.
 */
export function releasePlatforms({ skipMacos = false } = {}) {
  return releasePlatformMatrix.filter((platform) => !(skipMacos && platform.macos));
}

/**
 * Returns the macOS files among release assets. A failed macOS run can leave
 * DMGs on the draft that were never notarized, so a release without macOS must
 * not publish while any of these are attached.
 */
export function macosReleaseAssets(assetNames) {
  return assetNames.filter((name) => /\.(dmg|app\.tar\.gz)(\.sig)?$/i.test(name));
}
