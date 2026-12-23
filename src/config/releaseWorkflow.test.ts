import { describe, expect, it } from "vitest";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import releasePleaseConfig from "../../release-please-config.json";
import releaseWorkflow from "../../.github/workflows/release.yml?raw";
import releasePleaseWorkflow from "../../.github/workflows/release-please.yml?raw";
import stageCliScript from "../../scripts/stage-cli.mjs?raw";
import tauriConfig from "../../src-tauri/tauri.conf.json?raw";
import tauriUpdaterConfig from "../../src-tauri/tauri.updater.conf.json?raw";

const updaterMetadataModuleUrl = pathToFileURL(
  resolve(process.cwd(), "scripts/release/updater-metadata.mjs"),
).href;
const releasePlatformsModuleUrl = pathToFileURL(
  resolve(process.cwd(), "scripts/release/release-platforms.mjs"),
).href;

describe("release workflow contract", () => {
  it("keeps Release Please releases draft until assets are uploaded", () => {
    expect(releasePleaseConfig).toMatchObject({
      draft: true,
      "force-tag-creation": true,
    });
    expect(releasePleaseWorkflow).toContain("actions: write");
    expect(releasePleaseWorkflow).toContain("Dispatch asset build");
    expect(releasePleaseWorkflow).toContain("gh workflow run release.yml");
    expect(releasePleaseWorkflow).toContain("--repo \"$GITHUB_REPOSITORY\"");
    expect(releasePleaseWorkflow).toContain("steps.release.outputs.tag_name");
  });

  it("syncs Cargo.lock after Release Please bumps Rust workspace versions", () => {
    expect(releasePleaseConfig.packages["."]["extra-files"]).toContainEqual({
      type: "toml",
      path: "Cargo.toml",
      jsonpath: "$.workspace.package.version",
    });
    expect(releasePleaseWorkflow).toContain("Sync release PR Cargo lockfile");
    expect(releasePleaseWorkflow).toContain("steps.release.outputs.prs_created == 'true'");
    expect(releasePleaseWorkflow).toContain("actions/checkout@v6");
    expect(releasePleaseWorkflow).toContain("fetch-depth: 0");
    expect(releasePleaseWorkflow).toContain("RELEASE_PLEASE_PRS: ${{ steps.release.outputs.prs }}");
    expect(releasePleaseWorkflow).toContain("headBranchName");
    expect(releasePleaseWorkflow).not.toContain("gh pr list");
    expect(releasePleaseWorkflow).not.toContain("npm install --package-lock-only");
    expect(releasePleaseWorkflow).not.toContain("cargo metadata --format-version 1 --no-deps");
    expect(releasePleaseWorkflow).toContain("cargo update --workspace");
    expect(releasePleaseWorkflow).toContain("git diff --quiet -- Cargo.lock");
    expect(releasePleaseWorkflow).toContain("git add Cargo.lock");
    expect(releasePleaseWorkflow).toContain("chore: sync release Cargo.lock");
  });

  it("keeps the artifact release workflow responsible for tag releases", () => {
    expect(releaseWorkflow).toContain("tags:");
    expect(releaseWorkflow).toContain('- "v*"');
    expect(releaseWorkflow).toContain('if [[ "$TAG" == *-* ]]; then');
    expect(releaseWorkflow).toContain("tauri-apps/tauri-action@v0");
    expect(releaseWorkflow).toContain("releaseId:");
    expect(releaseWorkflow).toContain("Publish release");
  });

  it("can manually backfill assets onto an existing draft release", () => {
    expect(releaseWorkflow).toContain("tag:");
    expect(releaseWorkflow).toContain("release_tag:");
    expect(releaseWorkflow).toContain("Resolve existing release");
    expect(releaseWorkflow).toContain("github.rest.repos.listReleases");
    expect(releaseWorkflow).toContain("candidate.tag_name === releaseTag");
    expect(releaseWorkflow).toContain("core.setOutput('prerelease', String(release.prerelease || releaseTag.includes('-')))");
    expect(releaseWorkflow).toContain("needs.resolve-release.outputs.release_id");
    expect(releaseWorkflow).toContain("Publish the release");
    expect(releaseWorkflow).toContain("always() && needs.build.result == 'success'");
    expect(releaseWorkflow).toContain("needs.create-release.outputs.is_prerelease == 'true'");
    expect(releaseWorkflow).toContain("needs.resolve-release.outputs.is_prerelease == 'true'");
    expect(releaseWorkflow).toContain("needs: [create-release, resolve-release, build, plan-platforms]");
    expect(releaseWorkflow).not.toContain("needs.build-cli");
  });

  it("signs updater artifacts with tag-aware release metadata", () => {
    expect(releaseWorkflow).toContain("TAURI_SIGNING_PRIVATE_KEY: ${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}");
    expect(releaseWorkflow).toContain(
      "TAURI_SIGNING_PRIVATE_KEY_PASSWORD: ${{ secrets.TAURI_SIGNING_PRIVATE_KEY_PASSWORD }}",
    );
    expect(releaseWorkflow).toContain("tagName: ${{ github.ref_name }}");
    expect(releaseWorkflow).toContain("tagName: ${{ inputs.release_tag }}");
    expect(releaseWorkflow).toContain("WARDIAN_UPDATE_CHANNEL: ${{ needs.create-release.outputs.is_prerelease == 'false' && 'stable' || '' }}");
    expect(releaseWorkflow).toContain("WARDIAN_UPDATE_CHANNEL: ${{ needs.resolve-release.outputs.is_prerelease == 'false' && 'stable' || '' }}");
    expect(releaseWorkflow.match(/includeUpdaterJson: false/g)).toHaveLength(2);
    expect(releaseWorkflow).not.toContain("uploadUpdaterJson:");
    expect(releaseWorkflow).not.toContain("uploadUpdaterSignatures:");
    expect(releaseWorkflow).toContain("updaterJsonPreferNsis: true");
    expect(releaseWorkflow).toContain("Build (dry run)");
    expect(releaseWorkflow).toContain("ref: ${{ github.event_name == 'workflow_dispatch' && inputs.dry_run != 'true' && inputs.release_tag || github.event_name == 'workflow_dispatch' && inputs.tag != '' && inputs.tag || github.ref }}");
  });

  it("keeps local Tauri bundles free of updater signing while release builds opt in", () => {
    expect(JSON.parse(tauriConfig).bundle.createUpdaterArtifacts).toBe(false);
    expect(JSON.parse(tauriUpdaterConfig).bundle.createUpdaterArtifacts).toBe(true);
    expect(releaseWorkflow.match(/--config src-tauri\/tauri\.updater\.conf\.json/g)).toHaveLength(3);
  });

  it("signs, notarizes, and validates macOS release artifacts before publication", () => {
    expect(releaseWorkflow).toContain("Require macOS release credentials");
    expect(releaseWorkflow).toContain("APPLE_CERTIFICATE");
    expect(releaseWorkflow).toContain("APPLE_CERTIFICATE_PASSWORD");
    expect(releaseWorkflow).toContain("APPLE_ID");
    expect(releaseWorkflow).toContain("APPLE_PASSWORD");
    expect(releaseWorkflow).toContain("APPLE_TEAM_ID");
    expect(releaseWorkflow).toContain("Import macOS Developer ID certificate");
    expect(releaseWorkflow).toContain("Developer ID Application identity was not available after import");
    expect(releaseWorkflow).toContain("Notarize and replace final macOS DMGs");
    expect(releaseWorkflow).toContain("xcrun notarytool submit");
    expect(releaseWorkflow).toContain("Expected preliminary DMG release asset is missing");
    expect(releaseWorkflow).toContain('gh release upload "$RELEASE_TAG" "$dmg" --clobber --repo "$GITHUB_REPOSITORY"');
    expect(releaseWorkflow).toContain("Verify macOS release artifacts");
    expect(releaseWorkflow).toContain("NOTARIZATION_REQUIRED: ${{ github.event_name != 'workflow_dispatch' || inputs.dry_run != 'true' }}");
    expect(releaseWorkflow).toContain('if [[ "$NOTARIZATION_REQUIRED" == "true" ]]; then');
    const dryRunBuild = releaseWorkflow.match(/- name: Build \(dry run\)[\s\S]*?(?= {6}- name: Notarize and replace final macOS DMGs)/)?.[0];
    expect(dryRunBuild).toBeDefined();
    const dryRunBuildText = dryRunBuild ?? "";
    expect(dryRunBuildText).not.toContain("APPLE_ID:");
    expect(dryRunBuildText).not.toContain("APPLE_PASSWORD:");
    expect(dryRunBuildText).not.toContain("APPLE_TEAM_ID:");
    expect(releaseWorkflow).toContain("xcrun stapler validate");
    expect(releaseWorkflow).toContain("spctl --assess --type open --verbose=4 --context context:primary-signature");
    expect(releaseWorkflow).toContain("spctl --assess --type execute");
    expect(releaseWorkflow).toContain("*.app.tar.gz");
    expect(stageCliScript).toContain("signMacReleaseResource");
    expect(stageCliScript).toContain("'--options', 'runtime'");
    expect(stageCliScript).toContain("'--timestamp'");
  });

  it("keeps native window minimums aligned with the frontend resize guard", () => {
    const windowConfig = JSON.parse(tauriConfig).app.windows[0];

    expect(windowConfig.minWidth).toBe(320);
    expect(windowConfig.minHeight).toBe(240);
  });

  it("validates updater metadata before publishing releases", () => {
    expect(releaseWorkflow).toContain("Validate updater metadata");
    expect(releaseWorkflow).toContain("latest.json");
    expect(releaseWorkflow).toContain("windows-x86_64");
    expect(releaseWorkflow).toContain("linux-x86_64");
    expect(releaseWorkflow).toContain("darwin-aarch64");
    expect(releaseWorkflow).toContain("darwin-x86_64");
    expect(releaseWorkflow).toContain("const expectedTag =");
    expect(releaseWorkflow).toContain("const expectedVersion = expectedTag.replace(/^v/, '')");
    expect(releaseWorkflow).toContain("metadata.version !== expectedVersion");
    expect(releaseWorkflow).toContain("const releaseAssetNames = new Set(assets.map((asset) => asset.name))");
    expect(releaseWorkflow).toContain("const releaseAssetNameFromUrl = (candidateUrl) =>");
    expect(releaseWorkflow).toContain("parsed.hostname !== 'github.com'");
    expect(releaseWorkflow).toContain("tag !== expectedTag");
    expect(releaseWorkflow).toContain("releaseAssetNames.has(assetName)");
    expect(releaseWorkflow).toContain("needs.validate-updater-metadata.result == 'success'");
  });

  it("assembles stable updater metadata once after parallel builds", () => {
    expect(releaseWorkflow).toContain("assemble-updater-metadata:");
    expect(releaseWorkflow).toContain("Assemble and upload updater metadata");
    expect(releaseWorkflow).toContain("scripts/release/updater-metadata.mjs");
    expect(releaseWorkflow).toContain("requiredUpdaterSignatureNames");
    expect(releaseWorkflow).toContain("buildUpdaterMetadata");
    expect(releaseWorkflow).toContain("needs: [create-release, resolve-release, build, assemble-updater-metadata]");
    expect(releaseWorkflow).toContain("needs.assemble-updater-metadata.result == 'success'");
  });

  it("builds complete updater metadata from release assets", async () => {
    const { buildUpdaterMetadata, requiredUpdaterSignatureNames } = await import(
      /* @vite-ignore */ updaterMetadataModuleUrl
    );
    const tag = "v1.2.3";
    const bundleNames = [
      "Wardian_aarch64.app.tar.gz",
      "Wardian_x64.app.tar.gz",
      "Wardian_1.2.3_amd64.AppImage",
      "Wardian_1.2.3_amd64.deb",
      "Wardian_1.2.3_x64-setup.exe",
    ];
    const signatureNames = requiredUpdaterSignatureNames(tag);
    const signatures = Object.fromEntries(
      signatureNames.map((name: string) => [name, `signature:${name}`]),
    );

    const metadata = buildUpdaterMetadata({
      tag,
      repository: "wardian-app/Wardian",
      assetNames: [...bundleNames, ...signatureNames],
      signatures,
      pubDate: "2026-09-19T12:00:00.000Z",
    });

    expect(metadata).toMatchObject({
      version: "1.2.3",
      notes: "",
      pub_date: "2026-09-19T12:00:00.000Z",
      platforms: {
        "darwin-aarch64": {
          url: "https://github.com/wardian-app/Wardian/releases/download/v1.2.3/Wardian_aarch64.app.tar.gz",
        },
        "darwin-x86_64": {
          url: "https://github.com/wardian-app/Wardian/releases/download/v1.2.3/Wardian_x64.app.tar.gz",
        },
        "linux-x86_64": {
          url: "https://github.com/wardian-app/Wardian/releases/download/v1.2.3/Wardian_1.2.3_amd64.AppImage",
        },
        "windows-x86_64": {
          url: "https://github.com/wardian-app/Wardian/releases/download/v1.2.3/Wardian_1.2.3_x64-setup.exe",
        },
      },
    });
    expect(Object.keys(metadata.platforms)).toEqual([
      "darwin-aarch64",
      "darwin-aarch64-app",
      "darwin-x86_64",
      "darwin-x86_64-app",
      "linux-x86_64",
      "linux-x86_64-appimage",
      "linux-x86_64-deb",
      "windows-x86_64",
      "windows-x86_64-nsis",
    ]);
  });

  it("refuses to publish metadata with a missing platform signature", async () => {
    const { buildUpdaterMetadata, requiredUpdaterSignatureNames } = await import(
      /* @vite-ignore */ updaterMetadataModuleUrl
    );
    const tag = "v1.2.3";
    const signatureNames = requiredUpdaterSignatureNames(tag);
    const missingSignature = "Wardian_aarch64.app.tar.gz.sig";

    expect(() =>
      buildUpdaterMetadata({
        tag,
        repository: "wardian-app/Wardian",
        assetNames: [
          "Wardian_aarch64.app.tar.gz",
          "Wardian_x64.app.tar.gz",
          "Wardian_1.2.3_amd64.AppImage",
          "Wardian_1.2.3_amd64.deb",
          "Wardian_1.2.3_x64-setup.exe",
          ...signatureNames.filter((name: string) => name !== missingSignature),
        ],
        signatures: {},
      }),
    ).toThrow(`Missing updater signature asset: ${missingSignature}`);
  });

  it("requires macOS unless a release deliberately skips it", async () => {
    const { releasePlatforms } = await import(/* @vite-ignore */ releasePlatformsModuleUrl);
    const { buildUpdaterMetadata, requiredUpdaterSignatureNames } = await import(
      /* @vite-ignore */ updaterMetadataModuleUrl
    );
    const names = (platforms: { name: string }[]) => platforms.map((platform) => platform.name);

    expect(names(releasePlatforms())).toEqual(["windows", "macos-arm64", "macos-x64", "linux"]);
    expect(names(releasePlatforms({ skipMacos: true }))).toEqual(["windows", "linux"]);

    const tag = "v1.2.3";
    const signatureNames: string[] = requiredUpdaterSignatureNames(tag, { skipMacos: true });
    const metadata = buildUpdaterMetadata({
      tag,
      repository: "wardian-app/Wardian",
      assetNames: signatureNames.flatMap((name) => [name.replace(/\.sig$/, ""), name]),
      signatures: Object.fromEntries(signatureNames.map((name) => [name, `signature:${name}`])),
      skipMacos: true,
    });
    expect(Object.keys(metadata.platforms)).toEqual([
      "linux-x86_64",
      "linux-x86_64-appimage",
      "linux-x86_64-deb",
      "windows-x86_64",
      "windows-x86_64-nsis",
    ]);

    // Dry runs still build macOS, and Homebrew never points at a missing DMG.
    expect(releaseWorkflow).toContain(
      "SKIP_MACOS: ${{ vars.WARDIAN_RELEASE_SKIP_MACOS == 'true' && (github.event_name != 'workflow_dispatch' || inputs.dry_run != 'true') }}",
    );
    expect(releaseWorkflow).toContain("platform: ${{ fromJSON(needs.plan-platforms.outputs.platforms) }}");
    expect(releaseWorkflow).toMatch(
      /Dispatch tap cask update\s+if: steps\.app-token\.outputs\.token != '' && needs\.plan-platforms\.outputs\.skip_macos != 'true'/,
    );
  });

  it("refuses to publish leftover macOS files when a failed release is retried without macOS", async () => {
    const { macosReleaseAssets } = await import(/* @vite-ignore */ releasePlatformsModuleUrl);
    const failedNotarizationDraft = [
      "Wardian_1.2.3_aarch64.dmg",
      "Wardian_1.2.3_x64.dmg",
      "Wardian_aarch64.app.tar.gz",
      "Wardian_x64.app.tar.gz.sig",
    ];
    const otherAssets = [
      "Wardian_1.2.3_amd64.AppImage",
      "Wardian_1.2.3_amd64.deb",
      "Wardian_1.2.3_x64-setup.exe",
      "latest.json",
    ];
    expect(macosReleaseAssets([...otherAssets, ...failedNotarizationDraft])).toEqual(failedNotarizationDraft);
    expect(macosReleaseAssets(otherAssets)).toEqual([]);

    const publishJob = releaseWorkflow.slice(releaseWorkflow.indexOf("\n  publish:"));
    const guard = publishJob.indexOf("Refuse leftover macOS assets");
    expect(guard).toBeGreaterThan(-1);
    expect(guard).toBeLessThan(publishJob.indexOf("Publish the release"));
  });

  it("removes loose updater signature assets before release validation and publication", () => {
    expect(releaseWorkflow).toContain("cleanup-updater-signatures:");
    expect(releaseWorkflow).toContain("Remove loose updater signature assets");
    expect(releaseWorkflow).toContain("asset.name.endsWith('.sig')");
    expect(releaseWorkflow).toContain("deleteReleaseAsset");
    expect(releaseWorkflow).toContain("needs: [create-release, resolve-release, build, cleanup-updater-signatures, plan-platforms]");
    expect(releaseWorkflow).toContain("needs.cleanup-updater-signatures.result == 'success'");
  });

  it("guards manual updater backfill before publishing", () => {
    expect(releaseWorkflow).toContain("Ensure manual release is draft");
    expect(releaseWorkflow).toContain("manual backfill requires a draft release");
    expect(releaseWorkflow).toContain("release.draft");
    expect(releaseWorkflow).toContain("needs: [create-release, resolve-release, build, cleanup-updater-signatures, validate-updater-metadata, plan-platforms]");
  });

  it("dispatches package repository workflows after stable releases publish", () => {
    expect(releaseWorkflow).toContain("dispatch-package-workflows:");
    expect(releaseWorkflow).toContain("Dispatch package workflows");
    expect(releaseWorkflow).toContain("needs: [create-release, resolve-release, publish, validate-published-updater-endpoint, plan-platforms]");
    expect(releaseWorkflow).toContain("needs.publish.result == 'success'");
    expect(releaseWorkflow).toContain("needs.validate-published-updater-endpoint.result == 'success'");
    expect(releaseWorkflow).toContain("needs.create-release.outputs.is_prerelease == 'false'");
    expect(releaseWorkflow).toContain("needs.resolve-release.outputs.is_prerelease == 'false'");
    expect(releaseWorkflow).toContain("actions/create-github-app-token@v3.2.0");
    expect(releaseWorkflow).toContain("WARDIAN_RELEASE_DISPATCH_APP_ID");
    expect(releaseWorkflow).toContain("WARDIAN_RELEASE_DISPATCH_PRIVATE_KEY");
    expect(releaseWorkflow).toContain("actions.createWorkflowDispatch");
    expect(releaseWorkflow).toContain("owner: 'wardian-app'");
    expect(releaseWorkflow).toContain("repo: 'homebrew-tap'");
    expect(releaseWorkflow).toContain("workflow_id: 'update-cask.yml'");
    expect(releaseWorkflow).toContain("tag: process.env.RELEASE_TAG");
    expect(releaseWorkflow).toContain("repo: 'packages'");
    expect(releaseWorkflow).toContain("workflow_id: 'publish-apt.yml'");
    expect(releaseWorkflow).toContain("release_tag: process.env.RELEASE_TAG");
    expect(releaseWorkflow).not.toContain("HOMEBREW_TAP_DISPATCH_TOKEN");
    expect(releaseWorkflow).not.toContain("wardian-release-published");
    expect(releaseWorkflow).not.toContain("update-apt-repository:");
    expect(releaseWorkflow).not.toContain("uses: ./.github/workflows/apt-repository.yml");
  });

  it("checks the public updater endpoint before dispatching stable package updates", () => {
    expect(releaseWorkflow).toContain("validate-published-updater-endpoint:");
    expect(releaseWorkflow).toContain("Validate published updater endpoint");
    expect(releaseWorkflow).toContain("releases/latest/download/latest.json");
    expect(releaseWorkflow).toContain("const attempts = 10;");
    expect(releaseWorkflow).toContain("darwin-aarch64");
    expect(releaseWorkflow).toContain("darwin-x86_64");
  });

  it("publishes unified installers that carry the staged CLI", () => {
    expect(releaseWorkflow).not.toContain("Build CLI");
    expect(releaseWorkflow).not.toContain("cargo build --release -p wardian-cli --target");
    expect(releaseWorkflow).not.toContain("wardian-cli-x86_64-windows.exe");
    expect(releaseWorkflow).not.toContain("wardian-cli-aarch64-macos");
    expect(releaseWorkflow).not.toContain("wardian-cli-x86_64-macos");
    expect(releaseWorkflow).not.toContain("wardian-cli-x86_64-linux");
    expect(releaseWorkflow).not.toContain("Upload CLI dry-run artifact");
    expect(releaseWorkflow).toContain("crates/wardian-cli");
    expect(releaseWorkflow).toContain("WARDIAN_CLI_TARGET: ${{ matrix.platform.rust-target || '' }}");
    expect(releaseWorkflow).toContain("target/release/bundle/**/*.exe");
    expect(releaseWorkflow).toContain("target/*/release/bundle/**/*.dmg");
    expect(tauriConfig).toContain('"beforeBuildCommand": "npm run build && npm run stage-cli"');
    expect(tauriConfig).toContain('"resources/bin/*"');
    expect(stageCliScript).toContain("const buildArgs = ['build', '-p', 'wardian-cli'];");
    expect(stageCliScript).toContain("buildArgs.push('--release');");
    expect(stageCliScript).toContain("const target = process.env.WARDIAN_CLI_TARGET?.trim();");
    expect(stageCliScript).toContain("const stagedResource = join(destDir, exe);");
    expect(stageCliScript).toContain("signMacReleaseResource(stagedResource, profile)");
  });

  it("stages a current worktree CLI before dev startup", () => {
    expect(tauriConfig).toContain('"beforeDevCommand": "npm run stage-cli:dev && npm run vite"');
    expect(stageCliScript).toContain("profile !== 'dev'");
    expect(stageCliScript).toContain("profile === 'release'");
  });
});
